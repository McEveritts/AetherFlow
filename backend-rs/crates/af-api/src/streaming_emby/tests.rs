use super::client::do_emby_request;
use super::*;
use std::collections::HashMap;
use std::time::Duration;

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{delete, get, post},
    Json, Router,
};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};

#[derive(Default)]
struct MockEmbyState {
    command_hits: AtomicUsize,
    active_encoding_delete_hits: AtomicUsize,
    sessions_fail: AtomicBool,
}

#[test]
fn test_emby_url_validation_and_token_sanitization() {
    assert_eq!(
        validate_emby_server_url("http://127.0.0.1:8096/emby/").unwrap(),
        "http://127.0.0.1:8096/emby"
    );
    assert!(validate_emby_server_url("ftp://127.0.0.1:8096").is_err());
    assert!(validate_emby_server_url("http://user:pass@127.0.0.1:8096").is_err());
    assert!(validate_emby_server_url("http://127.0.0.1:8096?api_key=secret").is_err());
    assert!(validate_emby_server_url("http://169.254.169.254/latest").is_err());

    let dirty = "  ab\"cd\r\nef\x071234  ";
    assert_eq!(sanitize_emby_token(dirty), "abcdef1234");
    assert_eq!(mask_emby_api_key(dirty), "****1234");
}

#[test]
fn test_capability_resolution_fails_closed_when_missing_or_partial() {
    // 1. Missing both SupportsMediaControl and SupportsRemoteControl -> must fail closed (false)
    let missing_caps: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "sess-missing-caps",
        "Client": "Emby Web",
        "DeviceName": "Firefox",
        "SupportedCommands": ["DisplayMessage"],
        "NowPlayingItem": {
            "Id": "item-1",
            "Name": "Dune",
            "Type": "Movie"
        }
    }))
    .unwrap();
    let ev1 = resolve_emby_session_capabilities(&missing_caps);
    assert!(!ev1.supports_media_control);
    assert!(!ev1.supports_remote_control);
    assert!(!ev1.can_pause);
    assert!(!ev1.can_resume);
    assert!(!ev1.can_stop);
    assert!(!ev1.can_send_message);

    // 2. SupportsRemoteControl=true (standard Emby SessionInfo property), SupportedCommands=[], NowPlayingItem present
    // -> Playback controls allowed, but can_send_message MUST be false (never inferred from empty SupportedCommands!)
    let no_msg_cmd: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "sess-no-msg",
        "Client": "Emby Theater",
        "DeviceName": "Shield",
        "SupportsRemoteControl": true,
        "SupportedCommands": ["MoveUp", "Select", "Mute"],
        "NowPlayingItem": {
            "Id": "item-2",
            "Name": "Arrival",
            "Type": "Movie"
        }
    }))
    .unwrap();
    let ev2 = resolve_emby_session_capabilities(&no_msg_cmd);
    assert!(ev2.supports_media_control);
    assert!(ev2.supports_remote_control);
    assert!(ev2.can_pause);
    assert!(ev2.can_resume);
    assert!(ev2.can_stop);
    assert!(!ev2.can_send_message);

    // 3. SupportsRemoteControl=true, SupportedCommands=["DisplayMessage"], but NO NowPlayingItem
    // -> can_send_message is true, but playback controls (pause/resume/stop) are false
    let idle_session: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "sess-idle",
        "SupportsRemoteControl": true,
        "SupportedCommands": ["DisplayMessage"]
    }))
    .unwrap();
    let ev3 = resolve_emby_session_capabilities(&idle_session);
    assert!(ev3.supports_media_control);
    assert!(!ev3.can_pause);
    assert!(!ev3.can_resume);
    assert!(!ev3.can_stop);
    assert!(ev3.can_send_message);

    // 4. Conflicting flags: SupportsRemoteControl=true, but Capabilities.SupportsMediaControl=false -> fail closed!
    let conflicting: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "sess-conflict",
        "SupportsRemoteControl": true,
        "Capabilities": {
            "SupportsMediaControl": false,
            "SupportedCommands": ["DisplayMessage"]
        },
        "NowPlayingItem": {
            "Id": "item-3",
            "Name": "Blade Runner",
            "Type": "Movie"
        }
    }))
    .unwrap();
    let ev4 = resolve_emby_session_capabilities(&conflicting);
    assert!(!ev4.supports_media_control);
    assert!(!ev4.can_pause);
    assert!(!ev4.can_send_message);
}

#[test]
fn test_session_normalization_preserves_emby_fields_and_rejects_wrong_server_id() {
    let raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "emby-sess-42",
        "ServerId": "srv-emby-prod",
        "UserId": "u-99",
        "UserName": "claire",
        "Client": "Emby for Apple TV",
        "DeviceName": "Living Room Apple TV",
        "DeviceId": "atv-living-room",
        "ApplicationVersion": "2.1.4",
        "RemoteEndPoint": "192.168.10.25",
        "SupportsRemoteControl": true,
        "SupportedCommands": ["DisplayMessage", "Mute"],
        "PlayState": {
            "PositionTicks": 18_000_000_000i64,
            "IsPaused": false,
            "PlayMethod": "Transcode",
            "PlaySessionId": "ps-777",
            "MediaSourceId": "ms-111",
            "AudioStreamIndex": 1,
            "SubtitleStreamIndex": 2
        },
        "NowPlayingItem": {
            "Id": "ep-101",
            "Name": "Theerton",
            "Type": "Episode",
            "SeriesName": "Silo",
            "SeriesId": "ser-silo",
            "ParentIndexNumber": 2,
            "IndexNumber": 5,
            "ProductionYear": 2025,
            "RunTimeTicks": 36_000_000_000i64,
            "Container": "mkv",
            "Bitrate": 20_000_000i64,
            "Width": 3840,
            "Height": 2160,
            "PrimaryImageTag": "tag-ep-primary",
            "PrimaryImageItemId": "ep-101",
            "MediaStreams": [
                {
                    "Type": "Video",
                    "Index": 0,
                    "Codec": "hevc",
                    "Width": 3840,
                    "Height": 2160,
                    "ColorTransfer": "smpte2084",
                    "AverageFrameRate": 23.976,
                    "BitRate": 18_000_000
                },
                {
                    "Type": "Audio",
                    "Index": 1,
                    "Codec": "eac3",
                    "Channels": 6,
                    "ChannelLayout": "5.1",
                    "Language": "eng",
                    "BitRate": 768_000,
                    "IsDefault": true
                },
                {
                    "Type": "Subtitle",
                    "Index": 2,
                    "Codec": "subrip",
                    "Language": "eng"
                }
            ]
        },
        "TranscodingInfo": {
            "Container": "ts",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "VideoCodec": "h264",
            "AudioCodec": "aac",
            "Bitrate": 10_500_000,
            "Framerate": 64.2,
            "CompletionPercentage": 48.6,
            "VideoEncoderHwAccel": "vaapi",
            "TranscodeReasons": ["ContainerBitrateExceedsLimit"]
        }
    }))
    .unwrap();

    // Wrong expected_server_id must fail with WrongIdentity
    let mismatch =
        normalize_emby_session(raw.clone(), "Emby Vault", Some("srv-other-instance"), None);
    assert!(matches!(mismatch, Err(EmbyAdapterError::WrongIdentity(_))));

    // Matching expected_server_id normalizes cleanly into ActiveStreamSession
    let mut tracked = HashMap::new();
    tracked.insert(
        "emby:emby-sess-42:ep-101".to_string(),
        (125_000_000i64, "2026-11-01 22:00:00".to_string()),
    );
    let session = normalize_emby_session(raw, "Emby Vault", Some("srv-emby-prod"), Some(&tracked))
        .unwrap()
        .expect("active session");

    assert_eq!(session.provider, "emby");
    assert_eq!(session.server_name, "Emby Vault");
    assert_eq!(session.session_id, "emby-sess-42");
    assert_eq!(session.user_id, "u-99");
    assert_eq!(session.user_name, "claire");
    assert!(session.is_lan);
    assert_eq!(session.item_type, "Episode");
    assert_eq!(session.position_secs, 1800);
    assert_eq!(session.duration_secs, 3600);
    assert_eq!(session.progress_pct, 50.0);
    assert_eq!(session.play_method, "Transcode");
    assert_eq!(session.video_codec, "HEVC");
    assert_eq!(session.target_video_codec, "H264");
    assert_eq!(session.video_resolution, "4K UHD");
    assert_eq!(session.video_range, "HDR10");
    assert_eq!(session.video_framerate, 23.98);
    assert_eq!(session.audio_codec, "EAC3");
    assert_eq!(session.target_audio_codec, "AAC");
    assert_eq!(session.audio_layout, "5.1");
    assert_eq!(session.subtitle_codec, "SUBRIP");
    assert_eq!(session.hw_accel, "VAAPI");
    assert_eq!(session.bitrate_bps, 10_500_000);
    assert_eq!(session.bandwidth_mbps, 10.5);
    assert_eq!(session.session_data_bytes, 125_000_000);
    assert_eq!(session.started_at, "2026-11-01 22:00:00");
    assert!(session.has_artwork);
    assert_eq!(session.artwork_item_id, "ep-101");
    assert!(session.supports_media_control);
    assert!(session.supports_remote_control);
    assert!(session.can_send_message);
}

#[tokio::test]
async fn test_mock_http_server_validation_and_coming_soon_support_stage() {
    let app = Router::new()
        .route(
            "/System/Info",
            get(|headers: HeaderMap| async move {
                let token = headers
                    .get("X-Emby-Token")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let auth = headers
                    .get("X-Emby-Authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if token != "valid-emby-key-9876" || !auth.contains("Token=\"valid-emby-key-9876\"")
                {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                Json(serde_json::json!({
                    "Id": "emby-srv-001",
                    "ServerName": "Aether Emby",
                    "Version": "4.8.10.0",
                    "OperatingSystemDisplayName": "Debian GNU/Linux 12 (bookworm)"
                }))
                .into_response()
            }),
        )
        .route(
            "/Items/Counts",
            get(|| async {
                Json(serde_json::json!({
                    "MovieCount": 310,
                    "SeriesCount": 64,
                    "EpisodeCount": 2410,
                    "SongCount": 980,
                    "BoxSetCount": 19
                }))
            }),
        )
        .route(
            "/System/Info/Public",
            get(|| async {
                Json(serde_json::json!({
                    "Id": "emby-srv-001",
                    "ServerName": "Aether Emby Public",
                    "Version": "4.8.10.0"
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // 1. Authenticated validation succeeds and keeps support_stage = "coming_soon"
    let st = test_emby_connection(&server_url, "valid-emby-key-9876", Some("emby-srv-001"))
        .await
        .expect("valid connection");
    assert_eq!(st.provider, "emby");
    assert_eq!(st.name, "Aether Emby");
    assert_eq!(st.status, "connected");
    assert_eq!(st.support_stage, "coming_soon");
    assert_eq!(st.server_id, "emby-srv-001");
    assert_eq!(st.version, "4.8.10.0");
    assert_eq!(st.operating_system, "Debian GNU/Linux 12 (bookworm)");
    assert_eq!(st.api_key_masked, "****9876");
    assert_eq!(st.library_counts.movies, 310);
    assert_eq!(st.library_counts.series, 64);
    assert_eq!(st.library_counts.episodes, 2410);
    assert_eq!(st.library_counts.audio, 980);
    assert_eq!(st.library_counts.collections, 19);

    // 2. Wrong expected_server_id fails closed
    let wrong_id = test_emby_connection(&server_url, "valid-emby-key-9876", Some("wrong-srv-id"))
        .await
        .unwrap_err();
    assert!(matches!(wrong_id, EmbyAdapterError::WrongIdentity(_)));

    // 3. Invalid API key fails with AuthenticationFailed
    let bad_key = test_emby_connection(&server_url, "wrong-key", None)
        .await
        .unwrap_err();
    assert!(matches!(
        bad_key,
        EmbyAdapterError::AuthenticationFailed { status: 401, .. }
    ));

    // 4. Public probe without API key reports unconfigured and coming_soon
    let pub_st = test_emby_connection(&server_url, "", Some("emby-srv-001"))
        .await
        .expect("public discovery");
    assert_eq!(pub_st.status, "unconfigured");
    assert_eq!(pub_st.support_stage, "coming_soon");
    assert_eq!(pub_st.server_id, "emby-srv-001");

    server.abort();
}

#[tokio::test]
async fn test_session_commands_enforce_capabilities_identity_and_no_command_on_failure() {
    let state = Arc::new(MockEmbyState::default());
    let app_state = state.clone();

    let app =
        Router::new()
            .route(
                "/Sessions",
                get(
                    |State(st): State<Arc<MockEmbyState>>, headers: HeaderMap| async move {
                        if headers.get("X-Emby-Token").and_then(|v| v.to_str().ok())
                            != Some("emby-secret")
                        {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        if st.sessions_fail.load(Ordering::SeqCst) {
                            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                        }
                        Json(serde_json::json!([
                            {
                                "Id": "sess-full",
                                "ServerId": "srv-emby-1",
                                "UserId": "u1",
                                "UserName": "alex",
                                "Client": "Emby Web",
                                "DeviceName": "Chrome",
                                "DeviceId": "dev-chrome-1",
                                "SupportsRemoteControl": true,
                                "SupportedCommands": ["DisplayMessage"],
                                "PlayState": {
                                    "PositionTicks": 100_000_000,
                                    "IsPaused": false,
                                    "PlayMethod": "Transcode",
                                    "PlaySessionId": "ps-transcode-1"
                                },
                                "NowPlayingItem": {
                                    "Id": "item-1",
                                    "Name": "Interstellar",
                                    "Type": "Movie"
                                },
                                "TranscodingInfo": {
                                    "IsVideoDirect": false,
                                    "IsAudioDirect": true,
                                    "VideoCodec": "h264"
                                }
                            },
                            {
                                "Id": "sess-no-msg",
                                "ServerId": "srv-emby-1",
                                "UserId": "u2",
                                "UserName": "maya",
                                "Client": "Emby Roku",
                                "DeviceName": "Roku Ultra",
                                "DeviceId": "dev-roku",
                                "SupportsRemoteControl": true,
                                "SupportedCommands": ["Mute"],
                                "PlayState": {
                                    "PositionTicks": 50_000_000,
                                    "IsPaused": false,
                                    "PlayMethod": "DirectPlay"
                                },
                                "NowPlayingItem": {
                                    "Id": "item-2",
                                    "Name": "Silo",
                                    "Type": "Episode"
                                }
                            },
                            {
                                "Id": "sess-no-ctrl",
                                "ServerId": "srv-emby-1",
                                "UserId": "u3",
                                "UserName": "liam",
                                "Client": "DLNA",
                                "DeviceName": "TV",
                                "DeviceId": "dev-tv",
                                "SupportsRemoteControl": false,
                                "SupportedCommands": [],
                                "NowPlayingItem": {
                                    "Id": "item-3",
                                    "Name": "Track 1",
                                    "Type": "Audio"
                                }
                            }
                        ]))
                        .into_response()
                    },
                ),
            )
            .route(
                "/Sessions/:id/Playing/:cmd",
                post(
                    |State(st): State<Arc<MockEmbyState>>,
                     axum::extract::Path((_id, _cmd)): axum::extract::Path<(
                        String,
                        String,
                    )>| async move {
                        st.command_hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    },
                ),
            )
            .route(
                "/Sessions/:id/Message",
                post(
                    |State(st): State<Arc<MockEmbyState>>,
                     axum::extract::Path(_id): axum::extract::Path<String>,
                     Json(body): Json<serde_json::Value>| async move {
                        assert_eq!(body["Text"], "Maintenance soon");
                        st.command_hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    },
                ),
            )
            .route(
                "/Videos/ActiveEncodings",
                delete(|State(st): State<Arc<MockEmbyState>>| async move {
                    st.active_encoding_delete_hits
                        .fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }),
            )
            .with_state(app_state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // 1. Wrong provider target -> rejected before any HTTP command
    let err_prov = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "jellyfin".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-full".to_string(),
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_prov, EmbyAdapterError::WrongIdentity(_)));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 0);

    // 2. Wrong expected_server_id -> rejected before POST command
    let err_sid = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-wrong-999".to_string(),
            session_id: "sess-full".to_string(),
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_sid, EmbyAdapterError::WrongIdentity(_)));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 0);

    // 3. Demo prefix does NOT bypass capability verification (no fake Ok)
    let err_demo = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "demo-sess-01".to_string(),
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_demo, EmbyAdapterError::SessionNotFound(_)));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 0);

    // 4. Session without DisplayMessage rejects message command without sending POST
    let err_msg = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-no-msg".to_string(),
            command: "message".to_string(),
            header: "Admin".to_string(),
            message: "Hello".to_string(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_msg, EmbyAdapterError::CapabilityDenied(_)));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 0);

    // 5. Session with SupportsRemoteControl=false rejects pause command without sending POST
    let err_ctrl = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-no-ctrl".to_string(),
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_ctrl, EmbyAdapterError::CapabilityDenied(_)));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 0);

    // 6. Valid message command and stop command (with ActiveEncodings cleanup) succeed
    let msg_ok = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-full".to_string(),
            command: "message".to_string(),
            header: "Notice".to_string(),
            message: "Maintenance soon".to_string(),
        },
    )
    .await
    .expect("message command succeeds");
    assert_eq!(msg_ok.command, "message");
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 1);

    let stop_ok = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-full".to_string(),
            command: "stop".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .expect("stop command succeeds");
    assert!(stop_ok.active_encoding_stopped);
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 2);
    assert_eq!(state.active_encoding_delete_hits.load(Ordering::SeqCst), 1);

    // 7. Upstream HTTP 500 on fresh /Sessions capability check -> fails closed and issues no command
    state.sessions_fail.store(true, Ordering::SeqCst);
    let err_upstream = send_emby_session_command(
        &server_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-full".to_string(),
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(
        err_upstream,
        EmbyAdapterError::UpstreamStatus { status: 500, .. }
    ));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 2);

    // 8. Transport failure when target port is unreachable -> fails closed and issues no command
    let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_url = format!("http://{}", closed_listener.local_addr().unwrap());
    drop(closed_listener);

    let err_down = send_emby_session_command(
        &closed_url,
        "emby-secret",
        &EmbyCommandTarget {
            provider: "emby".to_string(),
            expected_server_id: "srv-emby-1".to_string(),
            session_id: "sess-full".to_string(),
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_down, EmbyAdapterError::Transport(_)));
    assert_eq!(state.command_hits.load(Ordering::SeqCst), 2);

    server.abort();
}

#[tokio::test]
async fn test_optional_event_capability_and_redirect_or_oversized_rejection() {
    let app = Router::new()
        .route(
            "/Plugins",
            get(|| async {
                Json(serde_json::json!([
                    {
                        "Id": "plg-1",
                        "Name": "Playback Reporting",
                        "Version": "2.1.0.0"
                    }
                ]))
            }),
        )
        .route(
            "/System/Info",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "http://127.0.0.1:9999/evil")],
                )
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // Optional event capability remains supported=false even when plugin is detected
    let ev_cap = probe_emby_optional_event_capability(&server_url, "emby-key").await;
    assert!(!ev_cap.supported);
    assert!(!ev_cap.verified);
    assert_eq!(ev_cap.plugin_name.as_deref(), Some("Playback Reporting"));
    assert_eq!(ev_cap.status, "unverified_plugin_detected");

    // Redirect response on /System/Info is rejected by Policy::none() / status.is_redirection()
    let redir_err = test_emby_connection(&server_url, "emby-key", None)
        .await
        .unwrap_err();
    assert!(matches!(redir_err, EmbyAdapterError::Transport(_)));

    // Oversized payload is rejected before buffering unbounded memory
    let small_limit_err = do_emby_request(
        reqwest::Method::GET,
        &format!("{}/Plugins", server_url),
        "emby-key",
        None,
        Duration::from_secs(3),
        16, // 16-byte limit
    )
    .await
    .unwrap_err();
    assert!(matches!(
        small_limit_err,
        EmbyAdapterError::PayloadTooLarge { limit_bytes: 16 }
    ));

    server.abort();
}

#[tokio::test]
async fn test_mock_http_live_sessions_artwork_and_honest_item_summaries() {
    let app =
        Router::new()
            .route(
                "/System/Info",
                get(|| async {
                    Json(serde_json::json!({
                        "Id": "emby-srv-hist",
                        "ServerName": "Emby Cinema",
                        "Version": "4.8.10.0"
                    }))
                }),
            )
            .route(
                "/Sessions",
                get(|| async {
                    Json(serde_json::json!([
                        {
                            "Id": "live-1",
                            "ServerId": "emby-srv-hist",
                            "UserId": "usr-1",
                            "UserName": "noah",
                            "Client": "Emby Android",
                            "DeviceName": "Pixel 9",
                            "DeviceId": "px9",
                            "RemoteEndPoint": "10.0.0.42",
                            "SupportsRemoteControl": true,
                            "SupportedCommands": ["DisplayMessage"],
                            "PlayState": {
                                "PositionTicks": 600_000_000i64,
                                "IsPaused": false,
                                "PlayMethod": "DirectPlay"
                            },
                            "NowPlayingItem": {
                                "Id": "mov-99",
                                "Name": "Oppenheimer",
                                "Type": "Movie",
                                "RunTimeTicks": 108_000_000_000i64,
                                "Container": "mkv"
                            }
                        },
                        {
                            "Id": "idle-2",
                            "ServerId": "emby-srv-hist",
                            "UserId": "usr-2",
                            "UserName": "idle-user",
                            "Client": "Emby Web"
                        }
                    ]))
                }),
            )
            .route(
                "/Users",
                get(|| async {
                    Json(serde_json::json!([
                        { "Id": "usr-1", "Name": "noah" }
                    ]))
                }),
            )
            .route(
                "/Users/usr-1/Items",
                get(
                    |axum::extract::Query(params): axum::extract::Query<
                        HashMap<String, String>,
                    >| async move {
                        if params.get("Filters").map(String::as_str) == Some("IsPlayed") {
                            Json(serde_json::json!({
                                "TotalRecordCount": 1,
                                "Items": [
                                    {
                                        "Id": "mov-99",
                                        "Name": "Oppenheimer",
                                        "Type": "Movie",
                                        "ProductionYear": 2023,
                                        "RunTimeTicks": 108_000_000_000i64,
                                        "Container": "mkv",
                                        "Bitrate": 24_000_000i64,
                                        "Width": 3840,
                                        "Height": 2160,
                                        "UserData": {
                                            "Played": true,
                                            "LastPlayedDate": "2026-10-31T21:30:00Z"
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
                "/Items/mov-99/Images/Primary",
                get(|| async {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "image/webp")],
                        vec![0x52u8, 0x49, 0x46, 0x46],
                    )
                }),
            );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let live = fetch_emby_live_sessions(
        "Emby Cinema",
        &server_url,
        "emby-token",
        Some("emby-srv-hist"),
    )
    .await
    .expect("live sessions");
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].session_id, "live-1");
    assert_eq!(live[0].item_name, "Oppenheimer");

    let summaries = fetch_emby_item_summaries(
        "Emby Cinema",
        &server_url,
        "emby-token",
        Some("emby-srv-hist"),
    )
    .await
    .expect("item summaries");
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0].session_key,
        "emby:emby-srv-hist:sync:usr-1:mov-99"
    );
    assert_eq!(summaries[0].provenance, "item_summary");
    assert_eq!(summaries[0].timestamp_certainty, "last_played");
    assert_eq!(summaries[0].byte_accuracy, "unrecorded");
    assert_eq!(summaries[0].data_used_bytes, 0);
    assert_eq!(summaries[0].watched_secs, 10800);
    assert_eq!(summaries[0].completion_pct, 100.0);

    let art = fetch_emby_artwork(&server_url, "emby-token", "mov-99")
        .await
        .expect("artwork");
    assert_eq!(art.content_type, "image/webp");
    assert_eq!(art.bytes, vec![0x52, 0x49, 0x46, 0x46]);

    server.abort();
}

#[test]
fn test_resolve_default_emby_url_respects_port_8097_tls_scheme_and_custom_listen_port() {
    use super::client::resolve_default_emby_url_from;

    // 1. Default fallback uses Emby's marketplace port 8097 (not Jellyfin's 8096).
    assert_eq!(EMBY_DEFAULT_URL, "http://127.0.0.1:8097");
    assert_eq!(EmbyServerConfig::default().url, "http://127.0.0.1:8097");
    assert_eq!(
        resolve_default_emby_url_from(None, None, ""),
        "http://127.0.0.1:8097"
    );

    // 2. External ingress respects tls_enabled = false vs tls_enabled = true.
    let http_external = af_models::AppIngressConfig {
        app_name: "emby".to_string(),
        public_domain: "emby.example.com".to_string(),
        external_access_enabled: true,
        listen_port: 8097,
        tls_enabled: false,
        ..Default::default()
    };
    assert_eq!(
        resolve_default_emby_url_from(None, Some(&http_external), "fallback.example.com"),
        "http://emby.example.com"
    );

    let https_external = af_models::AppIngressConfig {
        tls_enabled: true,
        ..http_external.clone()
    };
    assert_eq!(
        resolve_default_emby_url_from(None, Some(&https_external), "fallback.example.com"),
        "https://emby.example.com"
    );

    // 3. Local-only ingress uses configured custom listen_port on loopback.
    let custom_local = af_models::AppIngressConfig {
        app_name: "emby".to_string(),
        public_domain: "emby.example.com".to_string(),
        external_access_enabled: false,
        listen_port: 18097,
        tls_enabled: false,
        ..Default::default()
    };
    assert_eq!(
        resolve_default_emby_url_from(None, Some(&custom_local), "fallback.example.com"),
        "http://127.0.0.1:18097"
    );

    // 4. External enabled with empty public_domain falls back to custom listen_port.
    let empty_dom = af_models::AppIngressConfig {
        app_name: "emby".to_string(),
        public_domain: "   ".to_string(),
        external_access_enabled: true,
        listen_port: 18098,
        tls_enabled: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_default_emby_url_from(None, Some(&empty_dom), "fallback.example.com"),
        "http://127.0.0.1:18098"
    );

    // 5. Explicit EMBY_URL override wins and trims trailing slash.
    assert_eq!(
        resolve_default_emby_url_from(
            Some(" http://10.0.0.9:8097/emby/ "),
            Some(&https_external),
            "fallback.example.com"
        ),
        "http://10.0.0.9:8097/emby"
    );
}

#[test]
fn test_get_stored_emby_config_preserves_existing_operator_url_without_rewriting() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    crate::plugins::tests::ensure_shared_test_db();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO streaming_servers (provider, name, url, api_key, enabled, server_id)
             VALUES ('emby', 'Operator Emby', 'http://127.0.0.1:8096', 'op-key', 1, 'srv-op')",
            [],
        )
        .unwrap();
    }
    let cfg = get_stored_emby_config();
    assert_eq!(cfg.url, "http://127.0.0.1:8096");
    let stored_url: String = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT url FROM streaming_servers WHERE provider = 'emby'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_url, "http://127.0.0.1:8096");
}

#[test]
fn test_emby_normalize_computes_buffer_ahead_and_omits_for_direct_play() {
    use super::models::EmbySessionRaw;
    use super::normalize::normalize_emby_session;

    let transcode_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-tc-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "maya",
        "Client": "Emby Web",
        "DeviceName": "Firefox",
        "RemoteEndPoint": "192.168.1.50",
        "NowPlayingItem": {
            "Id": "item-1",
            "Name": "Severance",
            "Type": "Episode",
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
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "VideoCodec": "h264",
            "AudioCodec": "aac",
            "CompletionPercentage": 50.0,
            "Framerate": 95.0,
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let sess = normalize_emby_session(
        transcode_raw,
        "Emby",
        Some("srv-emby-1"),
        Some(&Default::default()),
    )
    .unwrap()
    .unwrap();
    // 50% of 3000s = 1500s; position 1000s => 500s buffered ahead
    assert_eq!(sess.buffered_secs, Some(500));
    assert_eq!(sess.hw_accel, "NVENC");
    assert!(!sess.started_at_observed);

    // Tracked Emby session sets started_at_observed = true
    let mut tracked = std::collections::HashMap::new();
    tracked.insert(
        "emby:em-tc-1:item-1".to_string(),
        (42_000_i64, "2026-11-30 12:00:00".to_string()),
    );
    let tracked_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-tc-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "maya",
        "NowPlayingItem": {
            "Id": "item-1",
            "Name": "Severance",
            "Type": "Episode",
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
            "Framerate": 42.0,
            "VideoEncoderHwAccel": "software"
        }
    }))
    .unwrap();
    let paused_tracked =
        normalize_emby_session(tracked_raw, "Emby", Some("srv-emby-1"), Some(&tracked))
            .unwrap()
            .unwrap();
    // Paused Emby transcode keeps its buffer (60% of 3000s - 1000s = 800s); persists "software" sentinel
    assert_eq!(paused_tracked.state, "paused");
    assert_eq!(paused_tracked.bandwidth_mbps, 0.0);
    assert_eq!(paused_tracked.buffered_secs, Some(800));
    assert_eq!(paused_tracked.hw_accel, "software");
    assert!(paused_tracked.started_at_observed);
    assert_eq!(paused_tracked.started_at, "2026-11-30 12:00:00");

    // Audio-only Emby transcode (PlayMethod: Transcode, IsVideoDirect: true) persists "audio-only"
    let audio_only_tc_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-audio-tc-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "erin",
        "NowPlayingItem": {
            "Id": "item-audio-tc",
            "Name": "Audio Only Emby",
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
            "VideoEncoderIsHardware": true,
            "HardwareAccelerationType": "vaapi"
        }
    }))
    .unwrap();
    let audio_only_tc = normalize_emby_session(
        audio_only_tc_raw,
        "Emby",
        Some("srv-emby-1"),
        Some(&Default::default()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(audio_only_tc.play_method, "Transcode");
    assert!(audio_only_tc.is_video_direct);
    assert_eq!(audio_only_tc.hw_accel, "audio-only");
    assert!(!af_services::is_hardware_accel(&audio_only_tc.hw_accel));

    // Emby CompletionPercentage: null yields None; DirectStream clears server-level HW accel
    let null_pct_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-null-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "casey",
        "NowPlayingItem": {
            "Id": "item-null",
            "Name": "Null Completion",
            "Type": "Movie",
            "RunTimeTicks": 30_000_000_000_i64,
            "Container": "mkv"
        },
        "PlayState": {
            "PositionTicks": 10_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "DirectStream"
        },
        "TranscodingInfo": {
            "Container": "mp4",
            "IsVideoDirect": true,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "CompletionPercentage": null,
            "HardwareAccelerationType": "vaapi"
        }
    }))
    .unwrap();
    let null_pct = normalize_emby_session(
        null_pct_raw,
        "Emby",
        Some("srv-emby-1"),
        Some(&Default::default()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(null_pct.play_method, "DirectStream");
    assert_eq!(null_pct.buffered_secs, None);
    assert_eq!(null_pct.transcode_progress_pct, 0.0);
    assert_eq!(null_pct.hw_accel, "");
    assert!(!null_pct.started_at_observed);

    let direct_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-dp-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "alex",
        "NowPlayingItem": {
            "Id": "item-2",
            "Name": "Dune",
            "Type": "Movie",
            "RunTimeTicks": 60_000_000_000_i64,
            "Container": "mkv"
        },
        "PlayState": {
            "PositionTicks": 10_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "DirectPlay"
        }
    }))
    .unwrap();
    let dp = normalize_emby_session(
        direct_raw,
        "Emby",
        Some("srv-emby-1"),
        Some(&Default::default()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(dp.buffered_secs, None);
    assert!(!dp.started_at_observed);
}

#[test]
fn test_emby_normalize_ignores_legacy_inactive_db_row_when_tracked_lookup_is_none() {
    use super::models::EmbySessionRaw;
    use super::normalize::normalize_emby_session;
    use crate::streaming_ext::tests::{init_isolated_streaming_db, TEST_STREAMING_DB_LOCK};

    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("emby_fc5_legacy_isolation");

    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT INTO streaming_history (session_key, provider, user_name, item_id, item_name, data_used_bytes, started_at, last_seen_at, ended_at, is_active, provenance)
             VALUES ('emby:em-legacy-1:item-legacy', 'emby', 'alex', 'item-legacy', 'Old Movie', 999999, '2025-01-01 00:00:00', '2025-01-01 01:00:00', '2025-01-01 01:00:00', 0, 'legacy_unverified')",
            [],
        )
        .unwrap();
    }

    let raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-legacy-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "alex",
        "NowPlayingItem": {
            "Id": "item-legacy",
            "Name": "Old Movie",
            "Type": "Movie",
            "RunTimeTicks": 30_000_000_000_i64,
            "Container": "mkv"
        },
        "PlayState": {
            "PositionTicks": 10_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "DirectPlay"
        }
    }))
    .unwrap();

    let sess = normalize_emby_session(raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert!(!sess.started_at_observed);
    assert_eq!(sess.session_data_bytes, 0);
    assert_ne!(sess.started_at, "2025-01-01 00:00:00");

    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[test]
fn test_emby_remux_music_transcode_missing_ti_and_portrait_resolution() {
    use super::models::EmbySessionRaw;
    use super::normalize::{format_resolution_label, normalize_emby_session};

    // NC4-10: portrait and landscape resolution classification by long/short edge
    assert_eq!(format_resolution_label(3840, 2160), "4K UHD");
    assert_eq!(format_resolution_label(2160, 3840), "4K UHD");
    assert_eq!(format_resolution_label(2560, 1440), "1440p QHD");
    assert_eq!(format_resolution_label(1440, 2560), "1440p QHD");
    assert_eq!(format_resolution_label(1920, 1080), "1080p FHD");
    assert_eq!(format_resolution_label(1080, 1920), "1080p FHD");
    assert_eq!(format_resolution_label(1280, 720), "720p HD");
    assert_eq!(format_resolution_label(720, 1280), "720p HD");
    assert_eq!(format_resolution_label(720, 480), "480p SD");
    assert_eq!(format_resolution_label(480, 720), "480p SD");
    assert_eq!(format_resolution_label(0, 1080), "1080p FHD");
    assert_eq!(format_resolution_label(1920, 0), "1080p FHD");
    assert_eq!(format_resolution_label(0, 0), "");

    // 1. Emby container remux: PlayMethod=Transcode with IsVideoDirect && IsAudioDirect -> DirectStream, empty hw, keeps buffer
    let remux_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-remux-1",
        "ServerId": "srv-emby-1",
        "UserId": "u1",
        "UserName": "alex",
        "NowPlayingItem": {
            "Id": "item-remux",
            "Name": "Remux Movie",
            "Type": "Movie",
            "RunTimeTicks": 30_000_000_000_i64,
            "Container": "mkv",
            "MediaStreams": [
                { "Type": "Video", "Codec": "hevc", "Width": 1080, "Height": 1920 },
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
            "VideoEncoderIsHardware": true,
            "HardwareAccelerationType": "nvenc"
        }
    }))
    .unwrap();
    let remux = normalize_emby_session(remux_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(remux.play_method, "DirectStream");
    assert_eq!(remux.hw_accel, "");
    assert!(remux.is_video_direct);
    assert!(remux.is_audio_direct);
    assert_eq!(remux.buffered_secs, Some(800));
    assert_eq!(remux.video_resolution, "1080p FHD");

    // 2. Emby music transcode (Audio): IsVideoDirect=false, server reports VAAPI + HW encoder -> audio-only
    let music_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-music-1",
        "ServerId": "srv-emby-1",
        "UserId": "u2",
        "UserName": "bob",
        "NowPlayingItem": {
            "Id": "item-music",
            "Name": "FLAC Track",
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
            "VideoEncoderIsHardware": true,
            "VideoEncoderHwAccel": "nvenc",
            "HardwareAccelerationType": "vaapi"
        }
    }))
    .unwrap();
    let music = normalize_emby_session(music_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(music.play_method, "Transcode");
    assert_eq!(music.hw_accel, "audio-only");
    assert!(music.is_video_direct);

    // 3. Emby AudioBook transcode -> audio-only even with VAAPI
    let book_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-book-1",
        "ServerId": "srv-emby-1",
        "UserId": "u3",
        "UserName": "carol",
        "NowPlayingItem": {
            "Id": "item-book",
            "Name": "Chapter 1",
            "Type": "AudioBook",
            "RunTimeTicks": 10_000_000_000_i64,
            "Container": "m4b"
        },
        "PlayState": {
            "PositionTicks": 1_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "aac",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "HardwareAccelerationType": "vaapi"
        }
    }))
    .unwrap();
    let book = normalize_emby_session(book_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(book.play_method, "Transcode");
    assert_eq!(book.hw_accel, "audio-only");
    assert!(book.is_video_direct);

    // 4. Emby MusicVideo without video -> audio-only; with video -> NVENC
    let mv_audio_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-mv-a",
        "ServerId": "srv-emby-1",
        "UserId": "u4",
        "UserName": "dan",
        "NowPlayingItem": {
            "Id": "item-mv-a",
            "Name": "MV Audio Only",
            "Type": "MusicVideo",
            "RunTimeTicks": 3_000_000_000_i64,
            "Container": "flac"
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
    }))
    .unwrap();
    let mv_audio = normalize_emby_session(mv_audio_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(mv_audio.hw_accel, "audio-only");
    assert!(mv_audio.is_video_direct);

    let mv_video_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-mv-v",
        "ServerId": "srv-emby-1",
        "UserId": "u5",
        "UserName": "erin",
        "NowPlayingItem": {
            "Id": "item-mv-v",
            "Name": "MV With Video",
            "Type": "MusicVideo",
            "RunTimeTicks": 3_000_000_000_i64,
            "Container": "mkv",
            "MediaStreams": [
                { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080 }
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
            "IsAudioDirect": true,
            "VideoCodec": "h264",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let mv_video = normalize_emby_session(mv_video_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(mv_video.hw_accel, "NVENC");
    assert!(!mv_video.is_video_direct);

    // 5. Emby Transcode with NO TranscodingInfo -> pins round-4 is_video_direct=false default
    let no_ti_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-no-ti",
        "ServerId": "srv-emby-1",
        "UserId": "u6",
        "UserName": "frank",
        "NowPlayingItem": {
            "Id": "item-no-ti",
            "Name": "Movie Without TranscodingInfo",
            "Type": "Movie",
            "RunTimeTicks": 36_000_000_000_i64,
            "Container": "mkv"
        },
        "PlayState": {
            "PositionTicks": 6_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "Transcoding"
        }
    }))
    .unwrap();
    let no_ti = normalize_emby_session(no_ti_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(no_ti.play_method, "Transcode");
    assert!(!no_ti.is_video_direct);
    assert_eq!(no_ti.hw_accel, "");

    // 6. NC5-3 / OC5-4: Metadata-sparse Movie with Width/Height and no MediaStreams/VideoCodec
    // must remain Transcode with its HW engine (not reclassified as DirectStream/audio-only).
    let sparse_movie_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-sparse-movie",
        "ServerId": "srv-emby-1",
        "UserId": "u7",
        "UserName": "grace",
        "NowPlayingItem": {
            "Id": "item-sparse-movie",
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
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let sparse_movie = normalize_emby_session(sparse_movie_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(sparse_movie.play_method, "Transcode");
    assert_eq!(sparse_movie.hw_accel, "NVENC");
    assert!(!sparse_movie.is_video_direct);
    assert_eq!(sparse_movie.video_resolution, "1080p FHD");

    // 7. NC5-3: Metadata-sparse Movie with 0x0 and no audio codec stays Transcode with HW engine
    let sparse_no_audio_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-sparse-no-audio",
        "ServerId": "srv-emby-1",
        "UserId": "u8",
        "UserName": "heidi",
        "NowPlayingItem": {
            "Id": "item-sparse-no-audio",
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
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let sparse_no_audio =
        normalize_emby_session(sparse_no_audio_raw, "Emby", Some("srv-emby-1"), None)
            .unwrap()
            .unwrap();
    assert_eq!(sparse_no_audio.play_method, "Transcode");
    assert_eq!(sparse_no_audio.hw_accel, "NVENC");
    assert!(!sparse_no_audio.is_video_direct);

    // 8. OC5-4: Audio item with IsAudioDirect=true remuxes to DirectStream with empty hw_accel
    let audio_remux_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-audio-remux",
        "ServerId": "srv-emby-1",
        "UserId": "u9",
        "UserName": "ivan",
        "NowPlayingItem": {
            "Id": "item-audio-remux",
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
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let audio_remux = normalize_emby_session(audio_remux_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(audio_remux.play_method, "DirectStream");
    assert_eq!(audio_remux.hw_accel, "");
    assert!(audio_remux.is_video_direct);
    assert!(audio_remux.is_audio_direct);

    // 9. Contract 17: Audio item with mjpeg "Video" stream + EmbeddedImage PNG ignores cover art
    let audio_mjpeg_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-audio-mjpeg",
        "ServerId": "srv-emby-1",
        "UserId": "u10",
        "UserName": "judy",
        "NowPlayingItem": {
            "Id": "item-audio-mjpeg",
            "Name": "Track With Cover Art",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "mp3",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "mp3",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let audio_mjpeg = normalize_emby_session(audio_mjpeg_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(audio_mjpeg.item_type, "Audio");
    assert_eq!(audio_mjpeg.video_codec, "");
    assert_eq!(audio_mjpeg.video_resolution, "");
    assert_eq!(audio_mjpeg.video_framerate, 0.0);
    assert_eq!(audio_mjpeg.play_method, "Transcode");
    assert_eq!(audio_mjpeg.hw_accel, "audio-only");
    assert!(audio_mjpeg.is_video_direct);

    // 10. Contract 17: MusicVideo with mjpeg cover stream before HEVC still picks up HEVC & NVENC
    let mv_art_hevc_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-mv-art-hevc",
        "ServerId": "srv-emby-1",
        "UserId": "u11",
        "UserName": "karl",
        "NowPlayingItem": {
            "Id": "item-mv-art-hevc",
            "Name": "MV Cover Plus Video",
            "Type": "MusicVideo",
            "RunTimeTicks": 3_000_000_000_i64,
            "Container": "mkv",
            "MediaStreams": [
                { "Type": "Video", "Codec": "mjpeg", "Width": 500, "Height": 500 },
                { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080 }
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
            "IsAudioDirect": true,
            "VideoCodec": "h264",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let mv_art_hevc = normalize_emby_session(mv_art_hevc_raw, "Emby", Some("srv-emby-1"), None)
        .unwrap()
        .unwrap();
    assert_eq!(mv_art_hevc.video_codec, "HEVC");
    assert_eq!(mv_art_hevc.video_resolution, "1080p FHD");
    assert_eq!(mv_art_hevc.hw_accel, "NVENC");
    assert!(!mv_art_hevc.is_video_direct);
}

#[test]
fn test_emby_round8_mjpeg_video_and_contract17_parity() {
    // 1. OC7-1 / FC7-1: Emby Video item whose only Video stream is mjpeg keeps MJPEG, fps, res, bitrate
    let mjpeg_video_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-mjpeg-video",
        "ServerId": "srv-emby-r8",
        "UserId": "u1",
        "UserName": "alice",
        "NowPlayingItem": {
            "Id": "item-mjpeg-video",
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
            "PlayMethod": "DirectPlay"
        }
    }))
    .unwrap();
    let mjpeg_video = normalize_emby_session(mjpeg_video_raw, "Emby", Some("srv-emby-r8"), None)
        .unwrap()
        .unwrap();
    assert_eq!(mjpeg_video.item_type, "Video");
    assert_eq!(mjpeg_video.video_codec, "MJPEG");
    assert_eq!(mjpeg_video.video_resolution, "720p HD");
    assert_eq!(mjpeg_video.video_framerate, 29.97);
    assert_eq!(mjpeg_video.bitrate_bps, 8_000_000);

    // 2. NC7-2: Sparse Movie + aac + nvenc (0x0, IsAudioDirect=true) keeps Transcode + NVENC
    let sparse_movie_aac_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-sparse-movie-aac",
        "ServerId": "srv-emby-r8",
        "UserId": "u2",
        "UserName": "bob",
        "NowPlayingItem": {
            "Id": "item-sparse-movie-aac",
            "Name": "Sparse Movie With AAC",
            "Type": "Movie",
            "RunTimeTicks": 54_000_000_000_i64,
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
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let sparse_movie_aac =
        normalize_emby_session(sparse_movie_aac_raw, "Emby", Some("srv-emby-r8"), None)
            .unwrap()
            .unwrap();
    assert_eq!(sparse_movie_aac.item_type, "Movie");
    assert_eq!(sparse_movie_aac.play_method, "Transcode");
    assert_eq!(sparse_movie_aac.hw_accel, "NVENC");
    assert!(!sparse_movie_aac.is_video_direct);

    // 3. NC7-1 / FC7-3 / OC7-3: Audio-like MusicVideo with resolution only is audio-only
    let mv_res_only_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-mv-res-only",
        "ServerId": "srv-emby-r8",
        "UserId": "u3",
        "UserName": "carol",
        "NowPlayingItem": {
            "Id": "item-mv-res-only",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "aac",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let mv_res_only = normalize_emby_session(mv_res_only_raw, "Emby", Some("srv-emby-r8"), None)
        .unwrap()
        .unwrap();
    assert_eq!(mv_res_only.item_type, "Audio");
    assert_eq!(mv_res_only.video_resolution, "");
    assert_eq!(mv_res_only.play_method, "Transcode");
    assert_eq!(mv_res_only.hw_accel, "audio-only");
    assert!(mv_res_only.is_video_direct);

    // 4. FC7-4: Raw Audio with real HEVC stream keeps video & NVENC
    let raw_audio_hevc_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-raw-audio-hevc",
        "ServerId": "srv-emby-r8",
        "UserId": "u4",
        "UserName": "dan",
        "NowPlayingItem": {
            "Id": "item-raw-audio-hevc",
            "Name": "Audio With Real HEVC",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "ts",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "VideoCodec": "h264",
            "AudioCodec": "aac",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let raw_audio_hevc =
        normalize_emby_session(raw_audio_hevc_raw, "Emby", Some("srv-emby-r8"), None)
            .unwrap()
            .unwrap();
    assert_eq!(raw_audio_hevc.item_type, "Audio");
    assert_eq!(raw_audio_hevc.video_codec, "HEVC");
    assert_eq!(raw_audio_hevc.video_resolution, "1080p FHD");
    assert_eq!(raw_audio_hevc.play_method, "Transcode");
    assert_eq!(raw_audio_hevc.hw_accel, "NVENC");
    assert!(!raw_audio_hevc.is_video_direct);

    // 5. Empty item type with mjpeg + 600x600 is audio-only
    let empty_mjpeg_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-empty-mjpeg",
        "ServerId": "srv-emby-r8",
        "UserId": "u5",
        "UserName": "erin",
        "NowPlayingItem": {
            "Id": "item-empty-mjpeg",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "mp3",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "mp3",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let empty_mjpeg = normalize_emby_session(empty_mjpeg_raw, "Emby", Some("srv-emby-r8"), None)
        .unwrap()
        .unwrap();
    assert_eq!(empty_mjpeg.item_type, "");
    assert_eq!(empty_mjpeg.video_codec, "");
    assert_eq!(empty_mjpeg.video_resolution, "");
    assert_eq!(empty_mjpeg.video_framerate, 0.0);
    assert_eq!(empty_mjpeg.play_method, "Transcode");
    assert_eq!(empty_mjpeg.hw_accel, "audio-only");
    assert!(empty_mjpeg.is_video_direct);

    // 6. Empty item type with fps only has video & keeps NVENC
    let empty_fps_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-empty-fps",
        "ServerId": "srv-emby-r8",
        "UserId": "u6",
        "UserName": "frank",
        "NowPlayingItem": {
            "Id": "item-empty-fps",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "ts",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let empty_fps = normalize_emby_session(empty_fps_raw, "Emby", Some("srv-emby-r8"), None)
        .unwrap()
        .unwrap();
    assert_eq!(empty_fps.item_type, "");
    assert_eq!(empty_fps.video_framerate, 24.0);
    assert_eq!(empty_fps.play_method, "Transcode");
    assert_eq!(empty_fps.hw_accel, "NVENC");
    assert!(!empty_fps.is_video_direct);
}

#[test]
fn test_emby_round9_empty_codec_streams_and_no_ti_parity() {
    // 1. NC8-2: Audio-like item with {Type: Video, Codec: ""} + cover dims + NVENC -> audio-only & dims cleared
    let audio_empty_codec_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-r9-audio-empty-codec",
        "ServerId": "srv-emby-r9",
        "UserId": "u1",
        "UserName": "alice",
        "NowPlayingItem": {
            "Id": "item-r9-audio-empty-codec",
            "Name": "Audio Empty Codec",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "aac",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let audio_empty_codec =
        normalize_emby_session(audio_empty_codec_raw, "Emby", Some("srv-emby-r9"), None)
            .unwrap()
            .unwrap();
    assert_eq!(audio_empty_codec.item_type, "Audio");
    assert_eq!(audio_empty_codec.video_codec, "");
    assert_eq!(audio_empty_codec.video_resolution, "");
    assert_eq!(audio_empty_codec.video_framerate, 0.0);
    assert_eq!(audio_empty_codec.video_range, "");
    assert_eq!(audio_empty_codec.play_method, "Transcode");
    assert_eq!(audio_empty_codec.hw_accel, "audio-only");
    assert!(audio_empty_codec.is_video_direct);

    // 2. NC8-2: Empty-type item with {Type: Video, Codec: "", VideoRange: "SDR"} only (no dims, no fps) -> audio-only
    let empty_range_only_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-r9-empty-range-only",
        "ServerId": "srv-emby-r9",
        "UserId": "u2",
        "UserName": "bob",
        "NowPlayingItem": {
            "Id": "item-r9-empty-range-only",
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
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "ts",
            "IsVideoDirect": false,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "VideoEncoderHwAccel": "nvenc"
        }
    }))
    .unwrap();
    let empty_range_only =
        normalize_emby_session(empty_range_only_raw, "Emby", Some("srv-emby-r9"), None)
            .unwrap()
            .unwrap();
    assert_eq!(empty_range_only.item_type, "");
    assert_eq!(empty_range_only.video_codec, "");
    assert_eq!(empty_range_only.video_resolution, "");
    assert_eq!(empty_range_only.video_framerate, 0.0);
    assert_eq!(empty_range_only.play_method, "Transcode");
    assert_eq!(empty_range_only.hw_accel, "audio-only");
    assert!(empty_range_only.is_video_direct);

    // 3. NC8-3: No-TranscodingInfo Transcode: empty type with mjpeg + 600x600 -> audio-only & cleared cover-art fields
    let no_ti_empty_mjpeg_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-r9-no-ti-empty-mjpeg",
        "ServerId": "srv-emby-r9",
        "UserId": "u3",
        "UserName": "carol",
        "NowPlayingItem": {
            "Id": "item-r9-no-ti-empty-mjpeg",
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
            "PlayMethod": "Transcode"
        }
    }))
    .unwrap();
    let no_ti_empty_mjpeg =
        normalize_emby_session(no_ti_empty_mjpeg_raw, "Emby", Some("srv-emby-r9"), None)
            .unwrap()
            .unwrap();
    assert_eq!(no_ti_empty_mjpeg.item_type, "");
    assert_eq!(no_ti_empty_mjpeg.video_codec, "");
    assert_eq!(no_ti_empty_mjpeg.video_resolution, "");
    assert_eq!(no_ti_empty_mjpeg.video_framerate, 0.0);
    assert_eq!(no_ti_empty_mjpeg.play_method, "Transcode");
    assert_eq!(no_ti_empty_mjpeg.hw_accel, "audio-only");
    assert!(no_ti_empty_mjpeg.is_video_direct);
    assert!(!no_ti_empty_mjpeg.is_audio_direct);

    // 4. NC8-3: No-TranscodingInfo Transcode: raw Audio with HEVC -> keeps video
    let no_ti_audio_hevc_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-r9-no-ti-audio-hevc",
        "ServerId": "srv-emby-r9",
        "UserId": "u4",
        "UserName": "dan",
        "NowPlayingItem": {
            "Id": "item-r9-no-ti-audio-hevc",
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
            "PlayMethod": "Transcode"
        }
    }))
    .unwrap();
    let no_ti_audio_hevc =
        normalize_emby_session(no_ti_audio_hevc_raw, "Emby", Some("srv-emby-r9"), None)
            .unwrap()
            .unwrap();
    assert_eq!(no_ti_audio_hevc.item_type, "Audio");
    assert_eq!(no_ti_audio_hevc.video_codec, "HEVC");
    assert_eq!(no_ti_audio_hevc.video_resolution, "1080p FHD");
    assert_eq!(no_ti_audio_hevc.play_method, "Transcode");
    assert!(!no_ti_audio_hevc.is_video_direct);
    assert_ne!(no_ti_audio_hevc.hw_accel, "audio-only");
}

#[tokio::test]
async fn test_emby_round9_item_summary_import_mjpeg_and_cover_art_parity() {
    let app = Router::new()
        .route(
            "/System/Info",
            get(|| async {
                Json(serde_json::json!({
                    "Id": "emby-srv-r9-hist",
                    "ServerName": "Emby R9",
                    "Version": "4.8.10"
                }))
            }),
        )
        .route(
            "/Users",
            get(|| async { Json(serde_json::json!([{ "Id": "usr-r9", "Name": "alice" }])) }),
        )
        .route(
            "/Users/usr-r9/Items",
            get(
                |axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>| async move {
                    if params.get("Filters").map(String::as_str) == Some("IsPlayed") {
                        Json(serde_json::json!({
                            "TotalRecordCount": 4,
                            "Items": [
                                // 1. Movie whose only Video stream is mjpeg keeps MJPEG, resolution & bitrate
                                {
                                    "Id": "em-hist-mjpeg-movie",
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
                                // 2. Audio with mjpeg stream + item Width/Height 600 persists empty codec & no resolution
                                {
                                    "Id": "em-hist-audio-cover",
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
                                // 3. Movie with mjpeg poster before HEVC persists HEVC
                                {
                                    "Id": "em-hist-movie-poster-hevc",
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
                                    "Id": "em-hist-empty-mjpeg",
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
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let summaries = fetch_emby_item_summaries(
        "Emby R9",
        &server_url,
        "emby-r9-token",
        Some("emby-srv-r9-hist"),
    )
    .await
    .expect("emby r9 item summaries");
    assert_eq!(summaries.len(), 4);

    let by_id = |id: &str| {
        summaries
            .iter()
            .find(|r| r.item_id == id)
            .expect("summary record")
    };

    let mjpeg_movie = by_id("em-hist-mjpeg-movie");
    assert_eq!(mjpeg_movie.video_codec, "MJPEG");
    assert_eq!(mjpeg_movie.video_resolution, "720p HD");
    assert_eq!(mjpeg_movie.bitrate_bps, 8_000_000);

    let audio_cover = by_id("em-hist-audio-cover");
    assert_eq!(audio_cover.video_codec, "");
    assert_eq!(audio_cover.video_resolution, "");

    let poster_hevc = by_id("em-hist-movie-poster-hevc");
    assert_eq!(poster_hevc.video_codec, "HEVC");
    assert_eq!(poster_hevc.video_resolution, "1080p FHD");
    assert_eq!(poster_hevc.bitrate_bps, 12_000_000);

    let empty_mjpeg = by_id("em-hist-empty-mjpeg");
    assert_eq!(empty_mjpeg.video_codec, "");
    assert_eq!(empty_mjpeg.video_resolution, "");

    server.abort();
}
