use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;

/// The type must write exactly the JSON the handlers wrote before it existed,
/// and read it back unchanged.
#[track_caller]
fn assert_wire<T>(value: T, before: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_value(&value).unwrap(), before);
    assert_eq!(serde_json::from_value::<T>(before).unwrap(), value);
}

#[test]
fn chat_bodies_keep_their_wire_format() {
    assert_wire(
        AiChatReply {
            reply: "Hello".into(),
            proposed_action: None,
        },
        json!({ "reply": "Hello" }),
    );
    assert_wire(
        AiChatReply {
            reply: "Restart Plex?".into(),
            proposed_action: Some(ProposedAction {
                action_type: "system_action".into(),
                action_id: 7,
                title: "Restart plex".into(),
                description: "Plex is not responding".into(),
                danger_level: "warn".into(),
                impact: "Streams stop".into(),
            }),
        },
        json!({
            "reply": "Restart Plex?",
            "proposed_action": {
                "type": "system_action",
                "action_id": 7,
                "title": "Restart plex",
                "description": "Plex is not responding",
                "danger_level": "warn",
                "impact": "Streams stop",
            },
        }),
    );
    // A reply without text is an error, and unknown fields are not.
    assert!(serde_json::from_value::<AiChatReply>(json!({ "text": "Hello" })).is_err());
    let newer = json!({ "reply": "Hello", "usage": {}, "proposed_action": { "ttl": 5 } });
    let newer: AiChatReply = serde_json::from_value(newer).unwrap();
    assert_eq!(newer.proposed_action, Some(ProposedAction::default()));
}

#[test]
fn the_chat_request_is_as_lenient_as_the_handler_was() {
    assert_wire(
        AiChatRequest {
            message: "Hi".into(),
            history: vec![ChatMessage {
                role: "user".into(),
                text: "Earlier".into(),
            }],
            model: "gemini-4-neon".into(),
            provider: "gemini".into(),
            ..Default::default()
        },
        json!({
            "message": "Hi",
            "history": [{ "role": "user", "text": "Earlier" }],
            "model": "gemini-4-neon",
            "provider": "gemini",
        }),
    );
    assert_wire(
        AiChatRequest {
            message: "Hi".into(),
            context_mode: Some("full".into()),
            metrics_snapshot: Some(json!({ "cpu": 1.5 })),
            system_logs: Some(json!([])),
            ..Default::default()
        },
        json!({
            "message": "Hi",
            "history": [],
            "model": "",
            "provider": "",
            "context_mode": "full",
            "metrics_snapshot": { "cpu": 1.5 },
            "system_logs": [],
        }),
    );

    // Dashboards before this release sent whole stored messages.
    let older: AiChatRequest = serde_json::from_value(json!({
        "message": "Hi",
        "history": [{
            "role": "assistant", "text": "Earlier", "at": "2026-12-24T08:00:00Z",
            "payload": null, "pending_actions": null, "model": "m", "provider": "p",
        }],
    }))
    .unwrap();
    assert_eq!(older.history[0].text, "Earlier");

    for body in [
        json!({}),
        json!({
            "message": 5, "history": "none", "model": null, "provider": [],
            "context_mode": 1, "metrics_snapshot": null, "system_logs": null,
        }),
        json!({ "history": [{ "role": 5 }] }),
    ] {
        assert_eq!(
            serde_json::from_value::<AiChatRequest>(body.clone()).unwrap(),
            AiChatRequest::default(),
            "{body}"
        );
    }
}

fn record() -> (MediaMetadataRecord, Value) {
    (
        MediaMetadataRecord {
            id: 4,
            file_path: "/media/Movie.2024.mkv".into(),
            filename: "Movie.2024.mkv".into(),
            title: "Movie".into(),
            year: "2024".into(),
            language: "en".into(),
            quality: "1080p".into(),
            subtitles_json: "[\"en\"]".into(),
            enriched_at: "2026-12-24T08:00:00+00:00".into(),
        },
        json!({
            "id": 4,
            "file_path": "/media/Movie.2024.mkv",
            "filename": "Movie.2024.mkv",
            "title": "Movie",
            "year": "2024",
            "language": "en",
            "quality": "1080p",
            "subtitles_json": "[\"en\"]",
            "enriched_at": "2026-12-24T08:00:00+00:00",
        }),
    )
}

#[test]
fn metadata_bodies_keep_their_wire_format() {
    let (record, record_json) = record();
    assert_wire(vec![record.clone()], json!([record_json]));
    assert_wire(
        MetadataScanStarted {
            message: "Metadata enrichment scan started".into(),
            path: "/media".into(),
            total: Some(1),
            status: MetadataScanState::Completed,
            partial: Some(false),
            truncated: Some(false),
            next_cursor: None,
        },
        json!({
            "message": "Metadata enrichment scan started",
            "path": "/media",
            "total": 1,
            "status": "completed",
            "partial": false,
            "truncated": false,
            "next_cursor": null,
        }),
    );
    let status = |state| MetadataScanStatus {
        scanning: false,
        status: state,
        partial: Some(true),
        truncated: Some(true),
        next_cursor: Some("/media/M".into()),
        progress: Some(100.0),
        total: Some(1),
        done: Some(1),
        processed: Some(1),
        results: vec![record.clone()],
        error: String::new(),
    };
    for (state, name) in [
        (MetadataScanState::Scanning, "scanning"),
        (MetadataScanState::Completed, "completed"),
        (MetadataScanState::Partial, "partial"),
        (MetadataScanState::Error, "error"),
    ] {
        assert_wire(
            status(state),
            json!({
                "scanning": false,
                "status": name,
                "partial": true,
                "truncated": true,
                "next_cursor": "/media/M",
                "progress": 100.0,
                "total": 1,
                "done": 1,
                "processed": 1,
                "results": [record_json],
                "error": "",
            }),
        );
    }
    let newer: MetadataScanStatus =
        serde_json::from_value(json!({ "scanning": true, "status": "paused" })).unwrap();
    assert_eq!(newer.status, MetadataScanState::Unknown);
    assert_eq!(newer.progress, None);
}

#[test]
fn metadata_scan_requests_read_as_before() {
    assert_wire(
        MetadataScanRequest {
            path: "/media".into(),
            cursor: None,
            reset: false,
        },
        json!({ "path": "/media" }),
    );
    assert_wire(
        MetadataScanRequest {
            path: "/media".into(),
            cursor: Some("/media/M".into()),
            reset: true,
        },
        json!({ "path": "/media", "cursor": "/media/M", "reset": true }),
    );
    let odd = json!({ "path": 1, "cursor": null, "reset": "yes" });
    assert_eq!(
        serde_json::from_value::<MetadataScanRequest>(odd).unwrap(),
        MetadataScanRequest::default()
    );
}

#[test]
fn bandwidth_bodies_keep_their_wire_format() {
    assert_wire(
        BandwidthRecommendation {
            recommended_upload_kbps: 5120,
            recommended_download_kbps: 10240,
            reasoning: "Keeps room for streams".into(),
            confidence: Some(0.85),
            swarm_health: "healthy".into(),
            suggestions: vec!["Limit seeding".into()],
        },
        json!({
            "recommended_upload_kbps": 5120,
            "recommended_download_kbps": 10240,
            "reasoning": "Keeps room for streams",
            "confidence": 0.85,
            "swarm_health": "healthy",
            "suggestions": ["Limit seeding"],
        }),
    );
    assert_wire(
        BandwidthUnavailable {
            error: "Retry shortly.".into(),
        },
        json!({ "error": "Retry shortly." }),
    );
    assert_wire(
        BandwidthApplied {
            message: "Limits applied successfully to deluge via RPC".into(),
            client: "deluge".into(),
            applied_client: "deluge".into(),
            upload_kbps: Some(500),
            download_kbps: Some(0),
            upload_limit_kbps: Some(500),
            download_limit_kbps: Some(0),
            rpc_response: "{}".into(),
        },
        json!({
            "message": "Limits applied successfully to deluge via RPC",
            "client": "deluge",
            "applied_client": "deluge",
            "upload_kbps": 500,
            "download_kbps": 0,
            "upload_limit_kbps": 500,
            "download_limit_kbps": 0,
            "rpc_response": "{}",
        }),
    );
    for (rollback, json_rollback) in [(None, Value::Null), (Some(false), json!(false))] {
        assert_wire(
            BandwidthApplyError {
                code: "BAD_GATEWAY".into(),
                message: "Unknown".into(),
                outcome_unknown: true,
                partial_apply: false,
                rollback_verified: rollback,
            },
            json!({
                "code": "BAD_GATEWAY",
                "message": "Unknown",
                "outcome_unknown": true,
                "partial_apply": false,
                "rollback_verified": json_rollback,
            }),
        );
    }

    assert_wire(
        ApplyBandwidthRequest {
            upload_kbps: 500,
            download_kbps: 1000,
            client: None,
        },
        json!({ "upload_kbps": 500, "download_kbps": 1000 }),
    );
}

#[test]
fn only_an_explicit_zero_removes_a_bandwidth_limit() {
    let read = serde_json::from_value::<ApplyBandwidthRequest>;
    assert_eq!(
        read(json!({ "upload_kbps": 0, "download_kbps": 2, "client": 3 })).unwrap(),
        ApplyBandwidthRequest {
            upload_kbps: 0,
            download_kbps: 2,
            client: None,
        }
    );
    for refused in [
        json!({}),
        json!({ "upload_kbps": 1 }),
        json!({ "download_kbps": 2 }),
        json!({ "upload_kbps": null, "download_kbps": 2 }),
        json!({ "upload_kbps": "1", "download_kbps": 2 }),
        json!({ "upload_kbps": 1, "download_kbps": 2.5 }),
    ] {
        assert!(read(refused.clone()).is_err(), "{refused}");
    }
}
