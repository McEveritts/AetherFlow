//! Each body below is what the API sent before these types were shared, with every key present, so
//! a failure here means the wire format changed.

use super::history::*;
use super::imports::*;
use super::patterns::*;
use super::portability::*;
use super::*;
use serde_json::json;
use std::fmt::Debug;

/// Decoding and encoding `body` must give `body` back. A renamed key fails twice: its value is
/// lost and the new key appears.
#[track_caller]
fn assert_wire<T: Serialize + DeserializeOwned>(body: Value) -> T {
    let value: T = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(serde_json::to_value(&value).unwrap(), body);
    value
}

#[track_caller]
fn assert_default_wire<T: Serialize + Default>(body: Value) {
    assert_eq!(serde_json::to_value(T::default()).unwrap(), body);
}

#[track_caller]
fn decode<T: DeserializeOwned>(body: Value) -> T {
    serde_json::from_value(body).unwrap()
}

fn rejects<T: DeserializeOwned>(body: Value) -> bool {
    serde_json::from_value::<T>(body).is_err()
}

fn server_json() -> Value {
    json!({
        "provider": "jellyfin",
        "name": "Living room",
        "url": "http://127.0.0.1:8096",
        "apiKeyMasked": "****abcd",
        "configured": true,
        "enabled": true,
        "status": "online",
        "supportStage": "stable",
        "serverId": "srv-1",
        "version": "10.11.0",
        "operatingSystem": "Linux",
        "lastConnectedAt": "2026-12-01T00:00:00Z",
        "libraryCounts": {
            "movies": 5,
            "series": 4,
            "episodes": 3,
            "audio": 2,
            "collections": 1,
        },
        "errorMessage": "Timed out",
    })
}

/// Text rather than `json!`, whose expansion hits the recursion limit at this size.
fn session_json() -> Value {
    serde_json::from_str(
        r#"{
        "sessionId": "s1",
        "provider": "jellyfin",
        "serverName": "Living room",
        "userId": "u1",
        "userName": "alice",
        "clientName": "Web",
        "deviceName": "Firefox",
        "deviceId": "d1",
        "appVersion": "10.11.0",
        "ipAddress": "192.0.2.10",
        "isLan": true,
        "itemId": "i1",
        "itemName": "Pilot",
        "itemType": "Episode",
        "seriesName": "Show",
        "seriesId": "show-1",
        "seasonNumber": 1,
        "episodeNumber": 2,
        "productionYear": 2024,
        "hasArtwork": true,
        "artworkItemId": "show-1",
        "state": "playing",
        "positionSecs": 60,
        "durationSecs": 600,
        "progressPct": 10.0,
        "playMethod": "Transcode",
        "container": "mkv",
        "targetContainer": "ts",
        "videoCodec": "hevc",
        "targetVideoCodec": "h264",
        "videoResolution": "4K",
        "videoRange": "HDR10",
        "videoFramerate": 23.976,
        "isVideoDirect": true,
        "audioCodec": "truehd",
        "targetAudioCodec": "aac",
        "audioChannels": 8,
        "audioLayout": "7.1",
        "audioLanguage": "eng",
        "isAudioDirect": true,
        "subtitleCodec": "pgs",
        "subtitleLanguage": "eng",
        "hwAccel": "vaapi",
        "transcodeReasons": ["VideoCodecNotSupported"],
        "transcodeProgressPct": 30.5,
        "transcodeFps": 120.0,
        "transcodeSpeed": 5.0,
        "transcodeThrottled": true,
        "bufferedSecs": 45,
        "bitrateBps": 8000000,
        "bandwidthMbps": 8.0,
        "sessionDataBytes": 60000000,
        "startedAt": "2026-12-01T00:00:00Z",
        "startedAtObserved": true,
        "playSessionId": "p1",
        "mediaSourceId": "m1",
        "supportsMediaControl": true,
        "supportsRemoteControl": true,
        "canSendMessage": true,
        "supportedCommands": ["Pause"]
    }"#,
    )
    .unwrap()
}

fn breakdown_json(label: &str) -> Value {
    json!([{
        "label": label,
        "count": 3,
        "pct": 75.0,
        "watchTimeSecs": 3600,
        "dataUsedBytes": 1000,
    }])
}

fn time_series_json() -> Value {
    json!([{
        "date": "2026-12-01",
        "plays": 3,
        "watchTimeSecs": 3600,
        "dataUsedBytes": 1000,
        "peakBandwidthMbps": 8.5,
        "directPlayCount": 1,
        "directStreamCount": 1,
        "transcodeCount": 1,
    }])
}

fn dashboard_json() -> Value {
    let play = json!({
        "id": 7,
        "sessionKey": "jellyfin:s1",
        "provider": "jellyfin",
        "serverName": "Living room",
        "userName": "alice",
        "clientName": "Web",
        "deviceName": "Firefox",
        "ipAddress": "192.0.2.10",
        "itemId": "i1",
        "itemName": "Pilot",
        "itemType": "Episode",
        "seriesName": "Show",
        "seasonNumber": 1,
        "episodeNumber": 2,
        "productionYear": 2024,
        "playMethod": "Transcode",
        "container": "mkv",
        "videoCodec": "hevc",
        "videoResolution": "4K",
        "audioCodec": "truehd",
        "audioChannels": 8,
        "hwAccel": "vaapi",
        "bitrateBps": 8_000_000,
        "bandwidthMbps": 8.0,
        "durationSecs": 600,
        "watchedSecs": 60,
        "dataUsedBytes": 60_000_000,
        "completionPct": 10.0,
        "startedAt": "2026-12-01T00:00:00Z",
        "lastSeenAt": "2026-12-01T00:01:00Z",
        "isActive": true,
    });
    json!({
        "servers": [server_json()],
        "liveSummary": {
            "activeStreams": 3,
            "directPlayCount": 1,
            "directStreamCount": 1,
            "transcodeCount": 1,
            "totalBitrateBps": 24_000_000,
            "totalBandwidthMbps": 24.0,
            "activeSessionBytes": 60_000_000,
            "lanStreams": 2,
            "wanStreams": 1,
            "hwTranscodeCount": 1,
            "swTranscodeCount": 0,
            "isDemoMode": true,
        },
        "activeSessions": [session_json()],
        "scheduledTasks": [{
            "id": "t1",
            "key": "RefreshLibrary",
            "provider": "jellyfin",
            "serverName": "Living room",
            "name": "Scan media library",
            "category": "Library",
            "description": "Scans folders",
            "state": "Running",
            "currentProgressPct": 12.5,
            "lastExecutionStatus": "Completed",
            "lastExecutionStart": "2026-12-01T00:00:00Z",
            "lastExecutionEnd": "2026-12-01T00:05:00Z",
            "lastErrorMessage": "None",
        }],
        "analytics": {
            "windowDays": 30,
            "totalPlays": 3,
            "totalWatchTimeSecs": 3600,
            "totalDataUsedBytes": 1000,
            "uniqueUsers": 1,
            "uniqueTitles": 2,
            "avgCompletionPct": 80.5,
            "peakBandwidthMbps": 8.5,
            "streamTypes": {
                "directPlayCount": 1,
                "directPlayPct": 33.3,
                "directStreamCount": 1,
                "directStreamPct": 33.3,
                "transcodeCount": 1,
                "transcodePct": 33.4,
            },
            "mediaTypeBreakdown": breakdown_json("Movie"),
            "resolutionBreakdown": breakdown_json("4K"),
            "codecBreakdown": breakdown_json("hevc"),
            "audioCodecBreakdown": breakdown_json("aac"),
            "clientBreakdown": breakdown_json("Web"),
            "hwAccelBreakdown": breakdown_json("vaapi"),
            "timeSeriesGranularity": "day",
            "timeSeries": time_series_json(),
            "topUsers": [{
                "userId": "u1",
                "userName": "alice",
                "provider": "jellyfin",
                "totalPlays": 3,
                "totalWatchSecs": 3600,
                "totalDataBytes": 1000,
                "uniqueItems": 2,
                "directPlayCount": 2,
                "transcodeCount": 1,
                "avgCompletionPct": 80.5,
                "lastDevice": "Firefox",
                "lastSeenAt": "2026-12-01T00:00:00Z",
            }],
            "topTitles": [{
                "itemId": "i1",
                "itemName": "Pilot",
                "itemType": "Episode",
                "seriesName": "Show",
                "productionYear": 2024,
                "provider": "jellyfin",
                "videoResolution": "4K",
                "videoCodec": "hevc",
                "totalPlays": 3,
                "uniqueViewers": 1,
                "totalWatchSecs": 3600,
                "totalDataBytes": 1000,
                "avgCompletionPct": 80.5,
                "lastWatchedAt": "2026-12-01T00:00:00Z",
            }],
            "recentHistory": [play],
            "historicalEstimates": [{
                "provenance": "legacy",
                "records": 9,
                "reportedWatchTimeSecs": 900,
                "undatedRecords": 2,
                "timeSeries": time_series_json(),
            }],
        },
        "updatedAt": "2026-12-01T00:00:00Z",
    })
}

#[test]
fn dashboard_keeps_its_wire_format() {
    let dashboard: StreamingDashboardResponse = assert_wire(dashboard_json());
    assert_eq!(dashboard.active_sessions[0].buffered_secs, Some(45));

    // Keys the server leaves out when they carry nothing, and the ones it always sends.
    let empty = serde_json::to_value(StreamingDashboardResponse {
        servers: vec![Default::default()],
        active_sessions: vec![Default::default()],
        ..Default::default()
    })
    .unwrap();
    assert!(empty.get("scheduledTasks").is_none());
    assert!(empty["servers"][0].get("errorMessage").is_none());
    let analytics = empty["analytics"].as_object().unwrap();
    for key in ["audioCodecBreakdown", "clientBreakdown", "hwAccelBreakdown"] {
        assert!(!analytics.contains_key(key), "{key}");
    }
    assert_eq!(analytics["codecBreakdown"], json!([]));
    let session = empty["activeSessions"][0].as_object().unwrap();
    let full = session_json();
    let mut absent: Vec<&str> = full
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .filter(|key| !session.contains_key(*key))
        .collect();
    absent.sort_unstable();
    assert_eq!(
        absent,
        [
            "artworkItemId",
            "audioLanguage",
            "bufferedSecs",
            "episodeNumber",
            "hwAccel",
            "mediaSourceId",
            "playSessionId",
            "productionYear",
            "seasonNumber",
            "seriesId",
            "seriesName",
            "subtitleCodec",
            "subtitleLanguage",
            "supportedCommands",
            "targetAudioCodec",
            "targetContainer",
            "targetVideoCodec",
            "transcodeFps",
            "transcodeProgressPct",
            "transcodeSpeed",
            "transcodeThrottled",
            "videoFramerate",
        ]
    );
}

#[test]
fn dashboard_reads_a_v4_0_0_server() {
    let mut body = dashboard_json();
    let root = body.as_object_mut().unwrap();
    root.remove("scheduledTasks").unwrap();
    let remove = |value: &mut Value, keys: &[&str]| {
        for key in keys {
            value.as_object_mut().unwrap().remove(*key).unwrap();
        }
    };
    remove(&mut body["servers"][0]["libraryCounts"], &["collections"]);
    remove(
        &mut body["liveSummary"],
        &["hwTranscodeCount", "swTranscodeCount"],
    );
    remove(
        &mut body["activeSessions"][0],
        &[
            "transcodeSpeed",
            "transcodeThrottled",
            "bufferedSecs",
            "startedAtObserved",
        ],
    );
    remove(
        &mut body["analytics"],
        &["audioCodecBreakdown", "clientBreakdown", "hwAccelBreakdown"],
    );
    let dashboard: StreamingDashboardResponse = decode(body);
    assert_eq!(dashboard.servers[0].library_counts.movies, 5);
    // "Not reported" stays distinct from zero.
    assert_eq!(dashboard.live_summary.hw_transcode_count, None);
    assert_eq!(dashboard.active_sessions[0].transcode_speed, None);
    assert!(!dashboard.active_sessions[0].started_at_observed);
    assert!(dashboard.scheduled_tasks.is_empty());
}

#[test]
fn dashboard_ignores_new_keys_and_reads_non_finite_numbers() {
    let mut body = dashboard_json();
    body["liveSummary"]["queuedStreams"] = json!(4);
    body["activeSessions"][0]["state"] = json!("casting");
    // The server writes `null` for NaN and infinity.
    body["activeSessions"][0]["bandwidthMbps"] = Value::Null;
    body["analytics"]["avgCompletionPct"] = Value::Null;
    let dashboard: StreamingDashboardResponse = decode(body);
    assert_eq!(dashboard.active_sessions[0].state, "casting");
    assert_eq!(dashboard.active_sessions[0].bandwidth_mbps, 0.0);
    assert_eq!(dashboard.analytics.avg_completion_pct, 0.0);
}

#[test]
fn one_malformed_session_fails_the_dashboard_instead_of_vanishing() {
    let mut body = dashboard_json();
    body["activeSessions"][0]["positionSecs"] = json!("sixty");
    let error = serde_json::from_value::<StreamingDashboardResponse>(body).unwrap_err();
    assert!(error.to_string().contains("sixty"), "{error}");
}

#[test]
fn provider_actions_keep_their_wire_format() {
    assert_wire::<UpdateStreamingServerRequest>(json!({
        "name": "Living room",
        "url": "http://127.0.0.1:8096",
        "apiKey": "key-1",
        "enabled": false,
    }));
    // Scripts may send the snake_case key and leave out everything but the URL.
    let minimal: UpdateStreamingServerRequest =
        decode(json!({ "url": "http://127.0.0.1:8096", "api_key": "key-1" }));
    assert_eq!(minimal.api_key.expose_secret(), "key-1");
    assert!(minimal.enabled);
    assert!(rejects::<UpdateStreamingServerRequest>(
        json!({ "name": "x" })
    ));

    assert_wire::<UpdateStreamingServerResponse>(json!({
        "message": "Saved",
        "server": server_json(),
    }));
    assert_default_wire::<UpdateStreamingServerResponse>(json!({ "message": "", "server": null }));
    assert_wire::<TestStreamingServerRequest>(json!({
        "provider": "jellyfin",
        "url": "http://127.0.0.1:8096",
        "apiKey": "key-1",
    }));
    assert_wire::<TestStreamingServerResponse>(json!({
        "ok": true,
        "message": "Connected",
        "server": server_json(),
    }));
    assert_wire::<StreamingSyncResponse>(json!({
        "message": "Imported",
        "imported": 5,
        "complete": true,
        "has_more": true,
        "remaining_sources": 2,
        "next_offset": 100,
    }));
    assert_default_wire::<StreamingSyncResponse>(json!({
        "message": "",
        "imported": 0,
        "complete": false,
        "has_more": false,
        "remaining_sources": 0,
        "next_offset": null,
    }));
    assert_wire::<SessionCommandRequest>(json!({
        "command": "message",
        "header": "Admin",
        "message": "Hello",
        "provider": "plex",
    }));
    assert_wire::<SessionCommandResponse>(json!({
        "message": "Sent",
        "provider": "emby",
        "sessionId": "s1",
        "command": "pause",
    }));
    assert_wire::<SessionCommandResponse>(json!({
        "message": "Sent",
        "sessionId": "s1",
        "command": "pause",
    }));
    assert_wire::<ScheduledTaskCommandRequest>(json!({ "provider": "emby", "action": "start" }));
    assert_wire::<ScheduledTaskCommandResponse>(json!({
        "ok": true,
        "message": "Started",
        "provider": "emby",
        "taskId": "t1",
        "action": "start",
    }));
    assert_wire::<StreamingDemoRequest>(json!({ "action": "clear" }));
    assert_wire::<StreamingDemoResponse>(json!({
        "message": "Loaded",
        "demoMode": true,
        "historySeeded": 40,
        "predictionsSeeded": 3,
    }));
    assert_wire::<StreamingDemoResponse>(json!({ "message": "Cleared", "demoMode": false }));
}

fn history_query_json() -> Value {
    json!({
        "window": "30d",
        "from": "2026-11-01",
        "until": "2026-12-01",
        "timezone": "Europe/Berlin",
        "provider": "jellyfin",
        "serverId": "srv-1",
        "userId": "u1",
        "client": "Web",
        "device": "Firefox",
        "itemId": "i1",
        "libraryId": "lib-1",
        "genre": "Drama",
        "mediaType": "Episode",
        "playMethod": "DirectPlay",
        "provenance": "observed",
        "search": "pilot",
        "sort": "startedAsc",
        "pageSize": 25,
        "includeExcluded": true,
    })
}

fn counts_json() -> Value {
    json!({
        "availableRecords": 9,
        "matchingRecords": 8,
        "undatedRecords": 7,
        "confirmedPlays": 6,
        "itemSummaries": 5,
        "legacyRecords": 4,
        "watchTimeSecs": 3,
        "estimatedBytes": 2,
    })
}

fn history_page_json() -> Value {
    json!({
        "schemaVersion": 1,
        "query": history_query_json(),
        "scope": {
            "snapshotToken": "snap",
            "watermark": 100,
            "revision": 3,
            "asOf": "2026-12-01T00:00:00Z",
            "expiresAt": "2026-12-01T00:15:00Z",
            "timezone": "Europe/Berlin",
            "permissionScope": "all",
            "sampleRetentionDays": 30,
            "dateSemantics": "started",
        },
        "counts": counts_json(),
        "items": [{
            "id": 7,
            "provider": "jellyfin",
            "serverId": "srv-1",
            "sourceEventId": "evt-1",
            "provenance": "observed",
            "timestampCertainty": "exact",
            "byteAccuracy": "estimated",
            "userId": "u1",
            "userName": "alice",
            "clientName": "Web",
            "deviceName": "Firefox",
            "deviceId": "d1",
            "ipAddress": "192.0.2.10",
            "itemId": "i1",
            "itemName": "Pilot",
            "itemType": "Episode",
            "seriesName": "Show",
            "playMethod": "DirectPlay",
            "watchedSecs": 60,
            "durationSecs": 600,
            "estimatedBytes": 1000,
            "startedAt": "2026-12-01T00:00:00Z",
            "lastSeenAt": "2026-12-01T00:01:00Z",
            "endedAt": "2026-12-01T00:01:00Z",
            "isActive": true,
            "included": true,
            "policyStatus": "included",
            "libraryIds": ["lib-1"],
            "genres": ["Drama"],
        }],
        "nextCursor": "cur",
    })
}

#[test]
fn history_page_keeps_its_wire_format() {
    let page: HistoryPage = assert_wire(history_page_json());
    assert_eq!(page.query.page_size, 25);

    // Unrecorded values are explicit nulls; only the admin-only identifiers are left out.
    assert_default_wire::<HistoryItem>(json!({
        "id": 0,
        "provider": "",
        "serverId": "",
        "sourceEventId": null,
        "provenance": "",
        "timestampCertainty": "",
        "byteAccuracy": "",
        "userId": "",
        "userName": "",
        "clientName": null,
        "deviceName": null,
        "itemId": "",
        "itemName": "",
        "itemType": null,
        "seriesName": null,
        "playMethod": null,
        "watchedSecs": null,
        "durationSecs": null,
        "estimatedBytes": null,
        "startedAt": null,
        "lastSeenAt": null,
        "endedAt": null,
        "isActive": false,
        "included": false,
        "policyStatus": "",
        "libraryIds": [],
        "genres": [],
    }));
}

#[test]
fn history_query_is_strict_for_the_server_and_tolerant_inside_a_page() {
    assert!(rejects::<HistoryQuery>(json!({ "usrId": "u1" })));
    // Paging tokens are accepted but never echoed.
    let query: HistoryQuery = decode(json!({ "cursor": "c", "snapshot": "s" }));
    assert_eq!(query.cursor.as_deref(), Some("c"));
    let echoed = serde_json::to_value(&query).unwrap();
    assert!(echoed.get("cursor").is_none() && echoed.get("snapshot").is_none());

    let mut body = history_page_json();
    body["query"]["maturity"] = json!("PG");
    body["query"].as_object_mut().unwrap().remove("genre");
    let page: HistoryPage = decode(body.clone());
    assert_eq!(page.query.client, "Web");
    assert_eq!(page.query.genre, "");
    body["query"] = json!("all");
    assert!(rejects::<HistoryPage>(body));
}

#[test]
fn pattern_reports_keep_their_wire_format() {
    let label_metrics = json!({
        "cohortDistinctPlays": 5,
        "sumOfLabelPlays": 6,
        "isOverlapping": true,
        "unlabeledPlays": 1,
    });
    let activity = json!({
        "timezone": "UTC",
        "window": "30d",
        "from": "2026-11-01",
        "until": "2026-12-01",
        "totalConfirmedPlays": 5,
        "totalWatchTimeSecs": 3600,
        "totalEstimatedBytes": 1000,
        "undatedRecords": 1,
        "hourlyBreakdown": [{
            "hour": 20,
            "playCount": 5,
            "watchTimeSecs": 3600,
            "estimatedBytes": 1000,
            "percentageOfPlays": 100.0,
        }],
        "weekdayBreakdown": [{
            "weekday": 2,
            "weekdayName": "Tuesday",
            "playCount": 5,
            "watchTimeSecs": 3600,
            "estimatedBytes": 1000,
            "percentageOfPlays": 100.0,
        }],
        "timeseries": [{
            "bucketStart": "2026-12-01T00:00:00Z",
            "bucketEnd": "2026-12-02T00:00:00Z",
            "playCount": 5,
            "watchTimeSecs": 3600,
            "estimatedBytes": 1000,
        }],
        "dstTransitionsObserved": ["2026-03-29"],
    });
    let bucket = |status: &str| {
        json!({
            "bucketStart": "2026-12-01T00:00:00Z",
            "bucketEnd": "2026-12-02T00:00:00Z",
            "peakConcurrency": 2,
            "avgConcurrency": 1.5,
            "peakBitrateBps": 8_000_000,
            "sampleCount": 20,
            "status": status,
        })
    };
    let concurrency = json!({
        "window": "30d",
        "from": "2026-11-01",
        "until": "2026-12-01",
        "timezone": "UTC",
        "retentionDays": 30,
        "retentionCutoff": "2026-11-01T00:00:00Z",
        "retentionLimited": true,
        "peakConcurrency": 2,
        "peakConcurrencyAt": "2026-12-01T20:00:00Z",
        "avgConcurrency": 1.5,
        "peakBitrateBps": 8_000_000,
        "totalSamplesAnalyzed": 20,
        "buckets": [
            bucket("available"),
            bucket("no_activity"),
            bucket("gap"),
            bucket("retention_expired"),
        ],
        "limitations": ["Samples expire"],
    });
    assert_wire::<PatternsSummaryReport>(json!({
        "activity": activity,
        "concurrency": concurrency,
    }));
    let newer: ConcurrencyBucket = decode(bucket("estimated"));
    assert_eq!(newer.status, ConcurrencyBucketStatus::Unknown);
    // Missing measurements are nulls, not zeros.
    let empty = serde_json::to_value(ConcurrencyReport::default()).unwrap();
    assert_eq!(empty["peakConcurrency"], Value::Null);
    assert!(empty.as_object().unwrap().contains_key("from"));

    let libraries = json!([{
        "provider": "jellyfin",
        "serverId": "srv-1",
        "libraryId": "lib-1",
        "libraryName": "Shows",
        "playCount": 5,
        "watchTimeSecs": 3600,
        "estimatedBytes": 1000,
        "distinctViewers": 1,
        "distinctItems": 2,
        "percentageOfPlays": 100.0,
    }]);
    let genres = json!([{
        "genre": "Drama",
        "playCount": 5,
        "watchTimeSecs": 3600,
        "estimatedBytes": 1000,
        "distinctViewers": 1,
        "distinctItems": 2,
        "percentageOfPlays": 100.0,
    }]);
    assert_wire::<LibraryDrilldownResponse>(
        json!({ "libraries": libraries, "metrics": label_metrics }),
    );
    assert_wire::<GenreDrilldownResponse>(json!({ "genres": genres, "metrics": label_metrics }));
    assert_wire::<DrilldownReport>(json!({
        "cohortDistinctPlays": 5,
        "cohortTotalWatchTimeSecs": 3600,
        "cohortTotalEstimatedBytes": 1000,
        "cohortDistinctUsers": 1,
        "cohortDistinctItems": 2,
        "users": [{
            "provider": "jellyfin",
            "serverId": "srv-1",
            "userId": "u1",
            "userName": "alice",
            "playCount": 5,
            "watchTimeSecs": 3600,
            "estimatedBytes": 1000,
            "distinctItems": 2,
            "lastPlayedAt": "2026-12-01T00:00:00Z",
            "directPlayCount": 2,
            "directStreamCount": 1,
            "transcodeCount": 1,
            "unknownMethodCount": 1,
            "percentageOfPlays": 100.0,
        }],
        "clients": [{
            "clientName": "Web",
            "deviceName": "Firefox",
            "playCount": 5,
            "watchTimeSecs": 3600,
            "estimatedBytes": 1000,
            "distinctUsers": 1,
            "directPlayCount": 2,
            "directStreamCount": 1,
            "transcodeCount": 1,
            "unknownMethodCount": 1,
            "percentageOfPlays": 100.0,
        }],
        "items": [{
            "provider": "jellyfin",
            "serverId": "srv-1",
            "itemId": "i1",
            "itemName": "Pilot",
            "itemType": "Episode",
            "seriesName": null,
            "playCount": 5,
            "watchTimeSecs": 3600,
            "estimatedBytes": 1000,
            "distinctViewers": 1,
            "lastPlayedAt": null,
            "percentageOfPlays": 100.0,
        }],
        "libraries": libraries,
        "libraryMetrics": label_metrics,
        "genres": genres,
        "genreMetrics": label_metrics,
    }));
}

#[test]
fn import_bodies_keep_their_wire_format() {
    assert_wire::<ImportStatusResponse>(json!({
        "maxBatchEvents": 1000,
        "checkpoints": [{
            "provider": "plex",
            "serverId": "srv-1",
            "source": "export",
            "checkpoint": "page-2",
            "imported": 5,
            "lastError": null,
            "updatedAt": "2026-12-01T00:00:00Z",
        }],
        "capabilities": [{
            "provider": "plex",
            "serverId": "srv-1",
            "realEventImportSupported": true,
            "jsonBatchImportSupported": true,
            "upstreamDirectFetchAvailable": true,
            "upstreamEndpointClassification": "event",
            "reason": "Supported",
        }],
    }));
    assert_wire::<UpstreamProbeRequest>(json!({
        "provider": "plex",
        "serverId": "srv-1",
        "endpointPath": "/status",
    }));
    let event = json!({
        "sourceEventId": "evt-1",
        "userId": "u1",
        "userName": "alice",
        "itemId": "i1",
        "itemName": "Pilot",
        "itemType": "Episode",
        "seriesName": "Show",
        "seriesId": "show-1",
        "seasonNumber": 1,
        "episodeNumber": 2,
        "productionYear": 2024,
        "startedAt": "2026-12-01T00:00:00Z",
        "endedAt": "2026-12-01T00:10:00Z",
        "watchedSecs": 600,
        "durationSecs": 600,
        "playMethod": "DirectPlay",
        "clientName": "Web",
        "deviceName": "Firefox",
        "deviceId": "d1",
        "ipAddress": "192.0.2.10",
        "container": "mkv",
        "videoCodec": "hevc",
        "videoResolution": "4K",
        "audioCodec": "truehd",
        "audioChannels": 8,
        "subtitleCodec": "pgs",
        "hwAccel": "vaapi",
        "bitrateBps": 8_000_000,
        "estimatedBytes": 1000,
        "libraries": [{ "id": "lib-1", "name": "Shows" }],
        "genres": ["Drama"],
    });
    let batch = json!({
        "provider": "plex",
        "serverId": "srv-1",
        "serverName": "Living room",
        "source": "export",
        "checkpoint": "page-2",
        "expectedCheckpoint": "page-1",
        "events": [event],
    });
    assert_wire::<ImportEventsBatchRequest>(batch.clone());
    let mut misspelled = batch;
    misspelled["events"][0]["watchSecs"] = json!(600);
    assert!(rejects::<ImportEventsBatchRequest>(misspelled));
    // Values a source did not record stay out of the request.
    assert_wire::<ImportedEventInput>(json!({
        "sourceEventId": "evt-1",
        "userId": "u1",
        "itemId": "i1",
        "itemName": "Pilot",
        "startedAt": "2026-12-01T00:00:00Z",
    }));
    assert_wire::<NativeExportImportRequest>(json!({
        "provider": "plex",
        "serverId": "srv-1",
        "serverName": null,
        "source": "export",
        "checkpoint": "page-2",
        "expectedCheckpoint": null,
        "format": "json",
        "payload": { "MediaContainer": {} },
    }));
    assert_wire::<ImportEventsBatchResponse>(json!({
        "provider": "plex",
        "serverId": "srv-1",
        "source": "export",
        "checkpoint": "page-2",
        "batchSize": 5,
        "insertedIncluded": 2,
        "deduplicatedRetries": 1,
        "confirmedOverlapDuplicates": 1,
        "ambiguousOverlaps": 1,
        "cumulativeImported": 12,
        "revision": 4,
        "outcomes": [{
            "sourceEventId": "evt-1",
            "historyId": 7,
            "disposition": "inserted",
            "policyStatus": "included",
            "matchedObservedIds": [3],
        }],
    }));
}

#[test]
fn policy_and_user_link_bodies_keep_their_wire_format() {
    let target = json!({
        "provider": "jellyfin",
        "serverId": "srv-1",
        "id": "u9",
        "name": "Kids",
    });
    let policy = json!({
        "minimumWatchSecs": 120,
        "reconnectWindowSecs": 60,
        "excludedUsers": [target],
        "excludedLibraries": [target],
        "policyRevision": 2,
        "historyRevision": 3,
        "semantics": {
            "minimumWatchSecsEffect": "a",
            "excludedUsersEffect": "b",
            "excludedLibrariesEffect": "c",
            "reconnectWindowSecsEffect": "d",
            "rawEvidencePreserved": true,
        },
    });
    assert_wire::<TrackingPolicyResponse>(policy.clone());
    let mut newer = policy;
    newer["excludedUsers"][0]["reason"] = json!("child account");
    let decoded: TrackingPolicyResponse = decode(newer.clone());
    assert_eq!(decoded.excluded_users[0].id, "u9");
    newer["excludedUsers"][0] = json!("u9");
    assert!(rejects::<TrackingPolicyResponse>(newer));

    let update = json!({
        "minimumWatchSecs": 120,
        "reconnectWindowSecs": 60,
        "excludedUsers": [target],
        "excludedLibraries": [],
    });
    assert_wire::<UpdateTrackingPolicyRequest>(update.clone());
    let mut unknown = update;
    unknown["excludedUsers"][0]["reason"] = json!("x");
    assert!(rejects::<UpdateTrackingPolicyRequest>(unknown));

    let link = json!({
        "afUserId": 1,
        "provider": "jellyfin",
        "serverId": "srv-1",
        "providerUserId": "u1",
    });
    assert_wire::<UpsertStreamingUserLinkRequest>(link.clone());
    assert_wire::<DeleteStreamingUserLinkRequest>(link.clone());
    let mut record = link;
    record["afUsername"] = json!("alice");
    assert_wire::<StreamingUserLinksResponse>(json!({
        "links": [record],
        "historyRevision": 3,
        "identitySemantics": "Links grant access",
    }));
    let unnamed = serde_json::to_value(StreamingUserLinkRecord::default()).unwrap();
    assert_eq!(unnamed["afUsername"], Value::Null);
}

#[test]
fn reconciliation_bodies_keep_their_wire_format() {
    let row = json!({
        "id": 7,
        "sessionKey": "jellyfin:s1",
        "provider": "jellyfin",
        "serverId": "srv-1",
        "sourceEventId": "evt-1",
        "userId": "u1",
        "userName": "alice",
        "itemId": "i1",
        "itemName": "Pilot",
        "itemType": "Episode",
        "playMethod": "DirectPlay",
        "clientName": "Web",
        "deviceName": "Firefox",
        "deviceId": "d1",
        "ipAddress": "192.0.2.10",
        "durationSecs": 600,
        "watchedSecs": 60,
        "dataUsedBytes": 1000,
        "bitrateBps": 8_000_000,
        "startedAt": "2026-12-01T00:00:00Z",
        "lastSeenAt": "2026-12-01T00:01:00Z",
        "endedAt": null,
        "provenance": "legacy",
        "timestampCertainty": "unknown",
        "byteAccuracy": "unrecorded",
        "policyStatus": "included",
    });
    assert_wire::<ReconciliationPreviewRequest>(json!({ "candidateIds": [7], "limit": 100 }));
    assert_wire::<ReconciliationPreviewResponse>(json!({
        "previewHash": "hash",
        "approvalToken": "token-1",
        "actorId": 1,
        "historyRevision": 3,
        "issuedAt": "2026-12-01T00:00:00Z",
        "expiresAt": "2026-12-01T00:15:00Z",
        "totalAffectedRows": 1,
        "countsBefore": counts_json(),
        "countsAfter": counts_json(),
        "affectedRows": [{
            "id": 7,
            "sessionKey": "jellyfin:s1",
            "classification": "item_summary",
            "rowFingerprint": "fp",
            "before": row,
            "after": row,
            "changes": [{
                "field": "provenance",
                "before": "legacy",
                "after": "item_summary",
                "reason": "No event evidence",
            }],
        }],
    }));
    for incomplete in [
        json!({ "previewHash": "h" }),
        json!({ "approvalToken": "t" }),
    ] {
        assert!(rejects::<ReconciliationPreviewResponse>(incomplete));
    }
    assert_wire::<ReconciliationApplyRequest>(json!({
        "previewHash": "hash",
        "approvalToken": "token-1",
    }));
    assert_wire::<ReconciliationApplyResponse>(json!({
        "auditId": 9,
        "previewHash": "hash",
        "appliedRows": 1,
        "backupPath": null,
        "historyRevision": 4,
        "countsBefore": counts_json(),
        "countsAfter": counts_json(),
        "createdAt": "2026-12-01T00:00:00Z",
    }));
}

fn record_counts_json(first: usize) -> Value {
    json!({
        "history": first,
        "labels": first + 1,
        "sessionSamples": first + 2,
        "bandwidthSamples": first + 3,
        "trackingPolicies": 1,
    })
}

fn archive_json() -> Value {
    let record = json!({
        "id": 7,
        "sessionKey": "jellyfin:s1",
        "provider": "jellyfin",
        "serverName": "Living room",
        "userId": "u1",
        "userName": "alice",
        "clientName": "Web",
        "itemId": "i1",
        "itemName": "Pilot",
        "itemType": "Episode",
        "seriesName": "Show",
        "seriesId": "show-1",
        "seasonNumber": 1,
        "episodeNumber": 2,
        "productionYear": null,
        "playMethod": "DirectPlay",
        "container": "mkv",
        "videoCodec": "hevc",
        "videoResolution": "4K",
        "audioCodec": "truehd",
        "audioChannels": 8,
        "subtitleCodec": "",
        "hwAccel": "",
        "transcodeReasons": "[]",
        "bitrateBps": 8_000_000,
        "durationSecs": 600,
        "watchedSecs": 60,
        "dataUsedBytes": 1000,
        "completionPct": 10.0,
        "startedAt": "2026-12-01T00:00:00Z",
        "lastSeenAt": "2026-12-01T00:01:00Z",
        "endedAt": null,
        "isActive": 0,
        "provenance": "observed",
        "serverId": "srv-1",
        "sourceEventId": null,
        "timestampCertainty": "exact",
        "byteAccuracy": "estimated",
        "policyStatus": "included",
    });
    json!({
        "manifest": {
            "format": "aetherflow.streaming",
            "formatVersion": 1,
            "schemaVersion": 2,
            "provenanceVersion": 1,
            "exportedAt": "2026-12-01T00:00:00Z",
            "recordCounts": record_counts_json(1),
            "omittedSamples": { "sessionSamples": 4, "bandwidthSamples": 5 },
            "redactedFields": ["ip_address"],
            "omittedTables": ["streaming_servers"],
            "sha256": "abc",
        },
        "data": {
            "history": [record],
            "labels": [{ "historyId": 7, "kind": "genre", "value": "drama", "name": "Drama" }],
            "sessionSamples": [{
                "historyId": 7,
                "sampledAt": 1_800_000_000,
                "observedSecs": 10,
                "playing": true,
                "bitrateBps": 8_000_000,
            }],
            "bandwidthSamples": [{
                "id": 1,
                "timestamp": "2026-12-01T00:00:00Z",
                "provider": "jellyfin",
                "activeStreams": 1,
                "directPlayCount": 1,
                "directStreamCount": 0,
                "transcodeCount": 0,
                "totalBitrateBps": 8_000_000,
                "bytesDelta": null,
            }],
            "trackingPolicy": {
                "minimumWatchSecs": 120,
                "excludedUsers": "[]",
                "excludedLibraries": "[]",
                "reconnectWindowSecs": 60,
            },
        },
    })
}

#[test]
fn archives_keep_their_wire_format_and_stay_strict() {
    let archive: StreamingArchive = assert_wire(archive_json());
    assert_eq!(archive.data.counts().total(), Some(5));

    // A complete archive leaves the omission out; an explicit null was never valid.
    let mut complete = archive_json();
    let manifest = complete["manifest"].as_object_mut().unwrap();
    manifest.remove("omittedSamples");
    assert_wire::<StreamingArchive>(complete.clone());
    complete["manifest"]["omittedSamples"] = Value::Null;
    assert!(rejects::<StreamingArchive>(complete));

    let mut extended = archive_json();
    extended["data"]["history"][0]["rating"] = json!(5);
    assert!(rejects::<StreamingArchive>(extended));
}

/// The manifest digest covers the serialized text, so the key order is part of the archive format.
#[test]
fn archive_key_order_is_stable() {
    let archive: StreamingArchive = decode(archive_json());
    let written = serde_json::to_string(&archive.data).unwrap();
    let mut last = 0;
    for key in [
        "\"history\"",
        "\"sessionKey\"",
        "\"serverName\"",
        "\"transcodeReasons\"",
        "\"completionPct\"",
        "\"provenance\"",
        "\"serverId\"",
        "\"policyStatus\"",
        "\"labels\"",
        "\"sessionSamples\"",
        "\"bandwidthSamples\"",
        "\"trackingPolicy\"",
        "\"minimumWatchSecs\"",
        "\"excludedUsers\"",
        "\"excludedLibraries\"",
        "\"reconnectWindowSecs\"",
    ] {
        let at = written.find(key).unwrap();
        assert!(at >= last, "{key} moved");
        last = at;
    }
}

#[test]
fn backup_requests_and_previews_keep_their_wire_format() {
    assert_wire::<PreviewRequest>(json!({ "mode": "merge", "archive": archive_json() }));
    assert_wire::<RestoreRequest>(json!({
        "mode": "replace",
        "archive": archive_json(),
        "approvalToken": "token-1",
    }));
    assert!(rejects::<PreviewRequest>(
        json!({ "mode": "wipe", "archive": archive_json() })
    ));

    let plan = json!({
        "insert": record_counts_json(1),
        "exactDuplicate": record_counts_json(2),
        "conflict": record_counts_json(3),
    });
    let conflict = json!({
        "table": "history",
        "archiveKey": "7",
        "existingKey": null,
        "reason": "Different content",
        "action": "keep_existing",
    });
    let preview = json!({
        "mode": "replace",
        "archiveSha256": "abc",
        "previewSha256": "def",
        "expiresAt": "2026-12-01T00:15:00Z",
        "archiveCounts": record_counts_json(1),
        "targetCounts": record_counts_json(2),
        "plan": plan,
        "replacementCounts": record_counts_json(3),
        "replacementNotice": "Existing history is removed",
        "omittedSamples": { "sessionSamples": 4, "bandwidthSamples": 5 },
        "partialTelemetryNotice": "Samples are missing",
        "conflicts": [conflict],
        "approvalToken": "token-1",
    });
    assert_wire::<PreviewResponse>(preview.clone());
    let merge = serde_json::to_value(PreviewResponse::default()).unwrap();
    assert_eq!(merge["replacementCounts"], Value::Null);
    assert_eq!(merge["replacementNotice"], Value::Null);
    assert!(merge.get("omittedSamples").is_none());
    assert!(merge.get("partialTelemetryNotice").is_none());

    // Another release may count more tables or leave one out.
    let mut newer = preview;
    newer["archiveCounts"]["bookmarks"] = json!(2);
    newer["plan"]["insert"]
        .as_object_mut()
        .unwrap()
        .remove("labels");
    newer["omittedSamples"]["bookmarkSamples"] = json!(1);
    let decoded: PreviewResponse = decode(newer);
    assert_eq!(decoded.archive_counts.history, 1);
    assert_eq!(decoded.plan.insert.labels, 0);
    assert_eq!(decoded.omitted_samples.unwrap().session_samples, 4);

    assert_wire::<RestoreResponse>(json!({
        "mode": "merge",
        "archiveSha256": "abc",
        "previewSha256": "def",
        "backupVerified": true,
        "archiveCounts": record_counts_json(1),
        "resultingCounts": record_counts_json(2),
        "plan": plan,
        "omittedSamples": { "sessionSamples": 4, "bandwidthSamples": 5 },
        "partialTelemetryNotice": "Samples are missing",
        "conflicts": [conflict],
    }));
}

#[test]
fn debug_output_hides_keys_and_approval_tokens() {
    fn shown(value: impl Debug) -> String {
        format!("{value:?}")
    }
    let secret = "s3cr3t-value";
    for output in [
        shown(decode::<UpdateStreamingServerRequest>(
            json!({ "url": "http://127.0.0.1", "apiKey": secret }),
        )),
        shown(decode::<TestStreamingServerRequest>(
            json!({ "apiKey": secret }),
        )),
        shown(decode::<ReconciliationPreviewResponse>(
            json!({ "previewHash": "h", "approvalToken": secret }),
        )),
        shown(decode::<ReconciliationApplyRequest>(
            json!({ "previewHash": "h", "approvalToken": secret }),
        )),
        shown(decode::<PreviewResponse>(
            json!({ "approvalToken": secret }),
        )),
        shown(decode::<RestoreRequest>(json!({
            "mode": "merge",
            "archive": archive_json(),
            "approvalToken": secret,
        }))),
    ] {
        assert!(!output.contains(secret), "{output}");
    }
}
