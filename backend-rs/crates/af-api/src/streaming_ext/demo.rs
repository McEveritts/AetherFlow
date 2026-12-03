use af_services::{ActiveStreamSession, StreamingScheduledTask};
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use rusqlite::params;
use std::env;
use std::sync::Mutex;

static DEMO_SESSION_EPOCH: Lazy<Mutex<Option<DateTime<Utc>>>> = Lazy::new(|| Mutex::new(None));

/// Longest synthetic demo item runtime (`Dune: Part Two`, 9960s).
const DEMO_MAX_ITEM_DURATION_SECS: i64 = 9_960;
/// Synthetic demo sessions report `started_at` 24 minutes before the anchored demo epoch.
const DEMO_START_OFFSET_SECS: i64 = 24 * 60;
/// Re-anchor threshold lowered by the 24-minute start offset so "Started" never exceeds
/// the longest demo item's runtime while staying stable across polls.
const DEMO_EPOCH_MAX_AGE_SECS: i64 = DEMO_MAX_ITEM_DURATION_SECS - DEMO_START_OFFSET_SECS;

fn resolve_demo_session_epoch_in(
    slot: &mut Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let max_age = chrono::Duration::seconds(DEMO_EPOCH_MAX_AGE_SECS);
    let stale = match *slot {
        Some(epoch) => now.signed_duration_since(epoch) > max_age || epoch > now,
        None => true,
    };
    if stale {
        *slot = Some(now);
    }
    slot.unwrap_or(now)
}

fn demo_session_epoch() -> DateTime<Utc> {
    let mut guard = DEMO_SESSION_EPOCH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    resolve_demo_session_epoch_in(&mut guard, Utc::now())
}

pub fn is_demo_mode_active() -> bool {
    if af_services::is_streaming_demo_mode() {
        return true;
    }
    env::var("AETHERFLOW_DEMO_MODE")
        .ok()
        .map(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

pub fn get_synthetic_demo_sessions() -> Vec<ActiveStreamSession> {
    build_synthetic_demo_sessions(demo_session_epoch())
}

pub fn get_synthetic_demo_scheduled_tasks() -> Vec<StreamingScheduledTask> {
    let now = demo_session_epoch();
    let ended = (now - chrono::Duration::hours(2)).to_rfc3339();
    let started = (now - chrono::Duration::hours(2) - chrono::Duration::minutes(6)).to_rfc3339();
    vec![
        StreamingScheduledTask {
            id: "demo-task-trickplay".to_string(),
            key: "RefreshTrickplayImages".to_string(),
            provider: "jellyfin".to_string(),
            server_name: "AetherFlow Media Vault".to_string(),
            name: "Generate Trickplay Images".to_string(),
            category: "Library".to_string(),
            description: "Generates trickplay preview images for videos in the library."
                .to_string(),
            state: "Running".to_string(),
            current_progress_pct: Some(84.0),
            last_execution_status: "Completed".to_string(),
            last_execution_start: started.clone(),
            last_execution_end: ended.clone(),
            last_error_message: String::new(),
        },
        StreamingScheduledTask {
            id: "demo-task-scan".to_string(),
            key: "RefreshLibrary".to_string(),
            provider: "jellyfin".to_string(),
            server_name: "AetherFlow Media Vault".to_string(),
            name: "Scan Media Library".to_string(),
            category: "Library".to_string(),
            description: "Scans your media library for new files and refreshes metadata."
                .to_string(),
            state: "Idle".to_string(),
            current_progress_pct: None,
            last_execution_status: "Completed".to_string(),
            last_execution_start: started,
            last_execution_end: ended,
            last_error_message: String::new(),
        },
    ]
}

fn build_synthetic_demo_sessions(epoch: DateTime<Utc>) -> Vec<ActiveStreamSession> {
    let started = (epoch - chrono::Duration::seconds(DEMO_START_OFFSET_SECS)).to_rfc3339();
    vec![
        ActiveStreamSession {
            session_id: "demo-sess-01".to_string(),
            provider: "jellyfin".to_string(),
            server_name: "AetherFlow Media Vault".to_string(),
            user_id: "usr-01".to_string(),
            user_name: "alex".to_string(),
            client_name: "Jellyfin Media Player".to_string(),
            device_name: "Living Room Apple TV 4K".to_string(),
            device_id: "appletv-4k-lr".to_string(),
            app_version: "1.11.1".to_string(),
            ip_address: "192.168.1.42".to_string(),
            is_lan: true,
            item_id: "item-dune-2".to_string(),
            item_name: "Dune: Part Two".to_string(),
            item_type: "Movie".to_string(),
            series_name: String::new(),
            series_id: String::new(),
            season_number: 0,
            episode_number: 0,
            production_year: 2024,
            has_artwork: false,
            artwork_item_id: String::new(),
            state: "playing".to_string(),
            position_secs: 4620,
            duration_secs: 9960,
            progress_pct: 46.4,
            play_method: "DirectPlay".to_string(),
            container: "MKV".to_string(),
            target_container: String::new(),
            video_codec: "HEVC".to_string(),
            target_video_codec: String::new(),
            video_resolution: "4K UHD".to_string(),
            video_range: "HDR10 / Dolby Vision".to_string(),
            video_framerate: 23.98,
            is_video_direct: true,
            audio_codec: "TRUEHD".to_string(),
            target_audio_codec: String::new(),
            audio_channels: 8,
            audio_layout: "7.1 Atmos".to_string(),
            audio_language: "ENG".to_string(),
            is_audio_direct: true,
            subtitle_codec: "PGS".to_string(),
            subtitle_language: "ENG".to_string(),
            hw_accel: String::new(),
            transcode_reasons: Vec::new(),
            transcode_progress_pct: 0.0,
            transcode_fps: 0.0,
            transcode_speed: None,
            transcode_throttled: None,
            buffered_secs: None,
            bitrate_bps: 28_400_000,
            bandwidth_mbps: 28.4,
            session_data_bytes: 16_401_000_000,
            started_at: started.clone(),
            started_at_observed: true,
            play_session_id: String::new(),
            media_source_id: String::new(),
            supports_media_control: true,
            supports_remote_control: true,
            can_send_message: true,
            supported_commands: Vec::new(),
        },
        ActiveStreamSession {
            session_id: "demo-sess-02".to_string(),
            provider: "jellyfin".to_string(),
            server_name: "AetherFlow Media Vault".to_string(),
            user_id: "usr-02".to_string(),
            user_name: "maya".to_string(),
            client_name: "Swiftfin iOS".to_string(),
            device_name: "iPhone 16 Pro".to_string(),
            device_id: "iphone16-maya".to_string(),
            app_version: "1.3.0".to_string(),
            ip_address: "198.51.100.89".to_string(),
            is_lan: false,
            item_id: "item-sev-s02e04".to_string(),
            item_name: "Woe's Hollow".to_string(),
            item_type: "Episode".to_string(),
            series_name: "Severance".to_string(),
            series_id: "ser-severance".to_string(),
            season_number: 2,
            episode_number: 4,
            production_year: 2025,
            has_artwork: false,
            artwork_item_id: String::new(),
            state: "playing".to_string(),
            position_secs: 1890,
            duration_secs: 3120,
            progress_pct: 60.6,
            play_method: "Transcode".to_string(),
            container: "MKV".to_string(),
            target_container: "TS".to_string(),
            video_codec: "HEVC".to_string(),
            target_video_codec: "H264".to_string(),
            video_resolution: "1080p FHD".to_string(),
            video_range: "SDR".to_string(),
            video_framerate: 23.98,
            is_video_direct: false,
            audio_codec: "EAC3".to_string(),
            target_audio_codec: "AAC".to_string(),
            audio_channels: 2,
            audio_layout: "Stereo".to_string(),
            audio_language: "ENG".to_string(),
            is_audio_direct: false,
            subtitle_codec: String::new(),
            subtitle_language: String::new(),
            hw_accel: "NVENC".to_string(),
            transcode_reasons: vec![
                "ContainerBitrateExceedsLimit".to_string(),
                "VideoRangeNotSupported".to_string(),
            ],
            transcode_progress_pct: 74.2,
            transcode_fps: 118.4,
            transcode_speed: None,
            transcode_throttled: None,
            buffered_secs: af_services::compute_buffered_secs_from_pct(
                "Transcode",
                Some(74.2),
                1890,
                3120,
            ),
            bitrate_bps: 8_200_000,
            bandwidth_mbps: 8.2,
            session_data_bytes: 1_937_250_000,
            started_at: started.clone(),
            started_at_observed: true,
            play_session_id: String::new(),
            media_source_id: String::new(),
            supports_media_control: true,
            supports_remote_control: true,
            can_send_message: true,
            supported_commands: Vec::new(),
        },
        ActiveStreamSession {
            session_id: "demo-sess-03".to_string(),
            provider: "jellyfin".to_string(),
            server_name: "AetherFlow Media Vault".to_string(),
            user_id: "usr-03".to_string(),
            user_name: "liam".to_string(),
            client_name: "Jellyfin Web".to_string(),
            device_name: "Firefox 135 (Linux)".to_string(),
            device_id: "ff-linux-liam".to_string(),
            app_version: "10.10.6".to_string(),
            ip_address: "192.168.1.118".to_string(),
            is_lan: true,
            item_id: "item-br2049".to_string(),
            item_name: "Blade Runner 2049".to_string(),
            item_type: "Movie".to_string(),
            series_name: String::new(),
            series_id: String::new(),
            season_number: 0,
            episode_number: 0,
            production_year: 2017,
            has_artwork: false,
            artwork_item_id: String::new(),
            state: "paused".to_string(),
            position_secs: 6410,
            duration_secs: 9840,
            progress_pct: 65.1,
            play_method: "DirectStream".to_string(),
            container: "MKV".to_string(),
            target_container: "MP4".to_string(),
            video_codec: "HEVC".to_string(),
            target_video_codec: String::new(),
            video_resolution: "4K UHD".to_string(),
            video_range: "HDR10".to_string(),
            video_framerate: 23.98,
            is_video_direct: true,
            audio_codec: "EAC3".to_string(),
            target_audio_codec: "AAC".to_string(),
            audio_channels: 6,
            audio_layout: "5.1".to_string(),
            audio_language: "ENG".to_string(),
            is_audio_direct: false,
            subtitle_codec: "SRT".to_string(),
            subtitle_language: "ENG".to_string(),
            hw_accel: String::new(),
            transcode_reasons: vec!["AudioCodecNotSupported".to_string()],
            transcode_progress_pct: 0.0,
            transcode_fps: 0.0,
            transcode_speed: None,
            transcode_throttled: None,
            buffered_secs: None,
            bitrate_bps: 18_600_000,
            bandwidth_mbps: 0.0,
            session_data_bytes: 14_903_250_000,
            started_at: started,
            started_at_observed: true,
            play_session_id: String::new(),
            media_source_id: String::new(),
            supports_media_control: true,
            supports_remote_control: true,
            can_send_message: true,
            supported_commands: Vec::new(),
        },
    ]
}

pub fn seed_streaming_demo_data() -> anyhow::Result<usize> {
    let mut conn = af_db::get_conn()?;

    struct DemoEntry {
        key: &'static str,
        user_id: &'static str,
        user_name: &'static str,
        client_name: &'static str,
        device_name: &'static str,
        ip: &'static str,
        item_id: &'static str,
        item_name: &'static str,
        item_type: &'static str,
        series_name: &'static str,
        season: i32,
        episode: i32,
        year: i32,
        method: &'static str,
        v_codec: &'static str,
        v_res: &'static str,
        a_codec: &'static str,
        a_ch: i32,
        hw: &'static str,
        bitrate: i64,
        dur: i64,
        watched: i64,
        pct: f64,
        hours_ago: i64,
    }

    let entries = [
        DemoEntry {
            key: "demo:hist:01",
            user_id: "usr-01",
            user_name: "alex",
            client_name: "Jellyfin Media Player",
            device_name: "Apple TV 4K",
            ip: "192.168.1.42",
            item_id: "it-01",
            item_name: "Oppenheimer",
            item_type: "Movie",
            series_name: "",
            season: 0,
            episode: 0,
            year: 2023,
            method: "DirectPlay",
            v_codec: "HEVC",
            v_res: "4K UHD",
            a_codec: "TRUEHD",
            a_ch: 8,
            hw: "",
            bitrate: 31_000_000,
            dur: 10800,
            watched: 10650,
            pct: 98.6,
            hours_ago: 3,
        },
        DemoEntry {
            key: "demo:hist:02",
            user_id: "usr-02",
            user_name: "maya",
            client_name: "Swiftfin iOS",
            device_name: "iPhone 16 Pro",
            ip: "198.51.100.89",
            item_id: "it-02",
            item_name: "Hello, Ms. Cobel",
            item_type: "Episode",
            series_name: "Severance",
            season: 2,
            episode: 1,
            year: 2025,
            method: "Transcode",
            v_codec: "H264",
            v_res: "1080p FHD",
            a_codec: "AAC",
            a_ch: 2,
            hw: "NVENC",
            bitrate: 8_500_000,
            dur: 3300,
            watched: 3250,
            pct: 98.5,
            hours_ago: 6,
        },
        DemoEntry {
            key: "demo:hist:03",
            user_id: "usr-03",
            user_name: "liam",
            client_name: "Jellyfin Web",
            device_name: "Firefox 135",
            ip: "192.168.1.118",
            item_id: "it-03",
            item_name: "The Batman",
            item_type: "Movie",
            series_name: "",
            season: 0,
            episode: 0,
            year: 2022,
            method: "DirectStream",
            v_codec: "HEVC",
            v_res: "4K UHD",
            a_codec: "AAC",
            a_ch: 6,
            hw: "",
            bitrate: 22_000_000,
            dur: 10560,
            watched: 10200,
            pct: 96.6,
            hours_ago: 12,
        },
        DemoEntry {
            key: "demo:hist:04",
            user_id: "usr-04",
            user_name: "sophia",
            client_name: "Jellyfin Android TV",
            device_name: "NVIDIA Shield Pro",
            ip: "192.168.1.55",
            item_id: "it-04",
            item_name: "Interstellar",
            item_type: "Movie",
            series_name: "",
            season: 0,
            episode: 0,
            year: 2014,
            method: "DirectPlay",
            v_codec: "HEVC",
            v_res: "4K UHD",
            a_codec: "DTS",
            a_ch: 6,
            hw: "",
            bitrate: 29_500_000,
            dur: 10140,
            watched: 10100,
            pct: 99.6,
            hours_ago: 19,
        },
        DemoEntry {
            key: "demo:hist:05",
            user_id: "usr-01",
            user_name: "alex",
            client_name: "Jellyfin Media Player",
            device_name: "Apple TV 4K",
            ip: "192.168.1.42",
            item_id: "it-05",
            item_name: "Goodbye, Mrs. Selvig",
            item_type: "Episode",
            series_name: "Severance",
            season: 2,
            episode: 2,
            year: 2025,
            method: "DirectPlay",
            v_codec: "HEVC",
            v_res: "4K UHD",
            a_codec: "EAC3",
            a_ch: 6,
            hw: "",
            bitrate: 15_200_000,
            dur: 2940,
            watched: 2900,
            pct: 98.6,
            hours_ago: 27,
        },
        DemoEntry {
            key: "demo:hist:06",
            user_id: "usr-02",
            user_name: "maya",
            client_name: "Swiftfin iOS",
            device_name: "iPad Pro M4",
            ip: "192.168.1.73",
            item_id: "it-06",
            item_name: "Who Is Alive?",
            item_type: "Episode",
            series_name: "Severance",
            season: 2,
            episode: 3,
            year: 2025,
            method: "DirectPlay",
            v_codec: "HEVC",
            v_res: "4K UHD",
            a_codec: "EAC3",
            a_ch: 6,
            hw: "",
            bitrate: 14_800_000,
            dur: 3180,
            watched: 3140,
            pct: 98.7,
            hours_ago: 36,
        },
        DemoEntry {
            key: "demo:hist:07",
            user_id: "usr-05",
            user_name: "noah",
            client_name: "Jellyfin Roku",
            device_name: "Roku Ultra",
            ip: "192.168.1.90",
            item_id: "it-07",
            item_name: "Civil War",
            item_type: "Movie",
            series_name: "",
            season: 0,
            episode: 0,
            year: 2024,
            method: "Transcode",
            v_codec: "H264",
            v_res: "1080p FHD",
            a_codec: "AAC",
            a_ch: 2,
            hw: "NVENC",
            bitrate: 9_800_000,
            dur: 6540,
            watched: 6400,
            pct: 97.9,
            hours_ago: 48,
        },
        DemoEntry {
            key: "demo:hist:08",
            user_id: "usr-04",
            user_name: "sophia",
            client_name: "Finamp",
            device_name: "Pixel 9 Pro",
            ip: "192.168.1.56",
            item_id: "it-08",
            item_name: "Random Access Memories (Track 1)",
            item_type: "Audio",
            series_name: "Daft Punk",
            season: 0,
            episode: 1,
            year: 2013,
            method: "DirectPlay",
            v_codec: "FLAC",
            v_res: "Audio Lossless",
            a_codec: "FLAC",
            a_ch: 2,
            hw: "",
            bitrate: 1_411_000,
            dur: 275,
            watched: 275,
            pct: 100.0,
            hours_ago: 52,
        },
        DemoEntry {
            key: "demo:hist:09",
            user_id: "usr-03",
            user_name: "liam",
            client_name: "Jellyfin Web",
            device_name: "MacBook Pro",
            ip: "192.168.1.119",
            item_id: "it-09",
            item_name: "Arrival",
            item_type: "Movie",
            series_name: "",
            season: 0,
            episode: 0,
            year: 2016,
            method: "DirectPlay",
            v_codec: "HEVC",
            v_res: "1080p FHD",
            a_codec: "EAC3",
            a_ch: 6,
            hw: "",
            bitrate: 11_200_000,
            dur: 6960,
            watched: 6890,
            pct: 99.0,
            hours_ago: 74,
        },
        DemoEntry {
            key: "demo:hist:10",
            user_id: "usr-01",
            user_name: "alex",
            client_name: "Jellyfin Media Player",
            device_name: "Apple TV 4K",
            ip: "192.168.1.42",
            item_id: "it-10",
            item_name: "Dune: Part One",
            item_type: "Movie",
            series_name: "",
            season: 0,
            episode: 0,
            year: 2021,
            method: "DirectPlay",
            v_codec: "HEVC",
            v_res: "4K UHD",
            a_codec: "TRUEHD",
            a_ch: 8,
            hw: "",
            bitrate: 27_600_000,
            dur: 9300,
            watched: 9240,
            pct: 99.4,
            hours_ago: 96,
        },
    ];

    let now = Utc::now();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for e in &entries {
        let start_ts =
            (now - chrono::Duration::hours(e.hours_ago) - chrono::Duration::seconds(e.watched))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
        let end_ts = (now - chrono::Duration::hours(e.hours_ago))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let data_bytes = e.watched * (e.bitrate / 8);

        tx.execute(
            r#"
            INSERT INTO streaming_history (
                session_key, provider, server_name, user_id, user_name,
                client_name, device_name, device_id, ip_address,
                item_id, item_name, item_type, series_name,
                season_number, episode_number, production_year,
                play_method, container, video_codec, video_resolution,
                audio_codec, audio_channels, hw_accel,
                bitrate_bps, duration_secs, watched_secs, data_used_bytes, completion_pct,
                started_at, last_seen_at, ended_at, is_active
            ) VALUES (
                ?1, 'demo', 'AetherFlow Media Vault', ?2, ?3,
                ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                ?12, ?13, ?14,
                ?15, 'MKV', ?16, ?17,
                ?18, ?19, ?20,
                ?21, ?22, ?23, ?24, ?25,
                ?26, ?27, ?27, 0
            )
            ON CONFLICT(session_key) DO UPDATE SET
                watched_secs = excluded.watched_secs,
                data_used_bytes = excluded.data_used_bytes,
                completion_pct = excluded.completion_pct
            "#,
            params![
                e.key,
                e.user_id,
                e.user_name,
                e.client_name,
                e.device_name,
                e.device_name,
                e.ip,
                e.item_id,
                e.item_name,
                e.item_type,
                e.series_name,
                e.season,
                e.episode,
                e.year,
                e.method,
                e.v_codec,
                e.v_res,
                e.a_codec,
                e.a_ch,
                e.hw,
                e.bitrate,
                e.dur,
                e.watched,
                data_bytes,
                e.pct,
                start_ts,
                end_ts,
            ],
        )?;
    }

    tx.execute(
        "DELETE FROM streaming_bandwidth_samples WHERE provider = 'demo'",
        [],
    )?;
    for i in (0..=48).rev() {
        let ts = (now - chrono::Duration::minutes(i * 30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let active = ((i % 4) + 1) as i32;
        let dp = ((active + 1) / 2).max(1);
        let ds = if active >= 3 { 1 } else { 0 };
        let tc = (active - dp - ds).max(0);
        let bitrate = (dp as i64 * 18_500_000) + (ds as i64 * 14_000_000) + (tc as i64 * 8_200_000);
        let bytes_delta = (bitrate / 8) * 1800;
        tx.execute(
            r#"
            INSERT INTO streaming_bandwidth_samples (
                timestamp, provider, active_streams, direct_play_count, direct_stream_count, transcode_count, total_bitrate_bps, bytes_delta
            ) VALUES (?1, 'demo', ?2, ?3, ?4, ?5, ?6, ?7)
            "#,
            params![ts, active, dp, ds, tc, bitrate, bytes_delta],
        )?;
    }

    tx.commit()?;
    {
        let mut guard = DEMO_SESSION_EPOCH
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(now);
    }
    af_services::set_streaming_demo_mode(true);
    Ok(entries.len())
}

pub fn clear_streaming_demo_data() -> anyhow::Result<()> {
    let mut conn = af_db::get_conn()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM streaming_history WHERE provider = 'demo' OR session_key LIKE 'demo:%'",
        [],
    )?;
    tx.execute(
        "DELETE FROM streaming_bandwidth_samples WHERE provider = 'demo'",
        [],
    )?;
    tx.commit()?;
    {
        let mut guard = DEMO_SESSION_EPOCH
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }
    af_services::set_streaming_demo_mode(false);
    Ok(())
}

#[cfg(test)]
mod demo_epoch_tests {
    use super::*;

    #[test]
    fn demo_epoch_stays_stable_within_runtime_and_reanchors_when_stale() {
        let t0 = DateTime::parse_from_rfc3339("2026-12-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let sessions = build_synthetic_demo_sessions(t0);
        let max_demo_duration = sessions.iter().map(|s| s.duration_secs).max().unwrap_or(0);
        assert_eq!(max_demo_duration, DEMO_MAX_ITEM_DURATION_SECS);
        let started_t0 = DateTime::parse_from_rfc3339(&sessions[0].started_at)
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            t0.signed_duration_since(started_t0).num_seconds(),
            DEMO_START_OFFSET_SECS
        );

        let mut slot = None;
        let anchored = resolve_demo_session_epoch_in(&mut slot, t0);
        assert_eq!(anchored, t0);

        // Polls within the lowered threshold keep the same epoch and never let
        // "Started" (epoch - 24m) exceed the longest item runtime.
        let t_poll = t0 + chrono::Duration::minutes(5);
        assert_eq!(resolve_demo_session_epoch_in(&mut slot, t_poll), t0);
        let t_boundary = t0 + chrono::Duration::seconds(DEMO_EPOCH_MAX_AGE_SECS);
        assert_eq!(resolve_demo_session_epoch_in(&mut slot, t_boundary), t0);
        assert_eq!(
            t_boundary.signed_duration_since(started_t0).num_seconds(),
            DEMO_MAX_ITEM_DURATION_SECS
        );

        // One second past the lowered threshold re-anchors so "Started" stays <= max runtime.
        let t_past_boundary = t_boundary + chrono::Duration::seconds(1);
        assert_eq!(
            resolve_demo_session_epoch_in(&mut slot, t_past_boundary),
            t_past_boundary
        );

        // Once older than the longest demo item's runtime (e.g. 3 days later), re-anchor.
        let t_three_days = t_past_boundary + chrono::Duration::days(3);
        let reanchored = resolve_demo_session_epoch_in(&mut slot, t_three_days);
        assert_eq!(reanchored, t_three_days);
        // Subsequent polls stay anchored to the refreshed epoch.
        assert_eq!(
            resolve_demo_session_epoch_in(&mut slot, t_three_days + chrono::Duration::seconds(30)),
            t_three_days
        );

        // Clock moving backwards also re-anchors so started_at is never in the future.
        let t_backward = t_three_days - chrono::Duration::minutes(10);
        assert_eq!(
            resolve_demo_session_epoch_in(&mut slot, t_backward),
            t_backward
        );
    }
}
