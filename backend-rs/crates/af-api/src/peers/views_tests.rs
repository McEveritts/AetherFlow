//! The admin API used to serialize these rows and bodies directly, so their own JSON is the
//! reference for the shared types.

use super::*;
use crate::peers::errors::{PeerError, PeerErrorDetail};
use axum::body::to_bytes;
use axum::response::IntoResponse;
use serde_json::{to_value, Value};

fn text(value: &str) -> Option<String> {
    Some(value.to_string())
}

#[test]
fn export_and_mount_views_match_their_rows() {
    for squash_uid in [Some(1000), None] {
        let row = PeerExport {
            id: "exp-1".into(),
            link_id: "link-1".into(),
            path: "/srv/media".into(),
            writable: true,
            squash_uid,
            squash_gid: squash_uid,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        assert_eq!(
            to_value(&row).unwrap(),
            to_value(export_view(row.clone())).unwrap()
        );
    }
    for last_error in [text("stale file handle"), None] {
        let row = PeerMount {
            id: "mnt-1".into(),
            link_id: "link-1".into(),
            remote_path: "/srv/media".into(),
            mount_path: "/mnt/af-peers/media-2/media".into(),
            unit_name: "mnt-media.mount".into(),
            writable: false,
            purpose: "media".into(),
            state: "mounted".into(),
            last_error,
        };
        assert_eq!(
            to_value(&row).unwrap(),
            to_value(mount_view(row.clone())).unwrap()
        );
    }
}

#[test]
fn transcode_worker_view_matches_its_row() {
    let probed = TranscodeWorker {
        link_id: "link-1".into(),
        enabled: true,
        weight: 10,
        max_jobs: 2,
        ffmpeg_version: text("7.1.3"),
        encoders: text("[\"h264_vaapi\"]"),
        render_node: text("/dev/dri/renderD128"),
        parity_ok: false,
        parity_error: text("Checksum differs"),
    };
    let unprobed = TranscodeWorker {
        ffmpeg_version: None,
        encoders: None,
        render_node: None,
        parity_error: None,
        ..probed.clone()
    };
    for row in [probed, unprobed] {
        assert_eq!(
            to_value(&row).unwrap(),
            to_value(transcode_worker_view(row.clone())).unwrap()
        );
    }
}

#[test]
fn render_node_view_matches_the_probe_result() {
    let full = RenderNodeInfo {
        path: "/dev/dri/renderD128".into(),
        vendor_id: text("0x8086"),
        vendor: text("intel"),
        vaapi_driver: text("iHD"),
        vaapi_decode_codecs: vec!["hevc".into()],
        vaapi_encode_codecs: vec!["h264".into()],
        supports_vpp: true,
    };
    let bare = RenderNodeInfo {
        path: "/dev/dri/renderD129".into(),
        vendor_id: None,
        vendor: None,
        vaapi_driver: None,
        vaapi_decode_codecs: Vec::new(),
        vaapi_encode_codecs: Vec::new(),
        supports_vpp: false,
    };
    for node in [full, bare] {
        assert_eq!(
            to_value(&node).unwrap(),
            to_value(render_node_view(node.clone())).unwrap()
        );
    }
}

#[test]
fn embedded_error_matches_the_error_body() {
    let body = PeerErrorBody {
        code: "peer_unreachable".into(),
        server: "media-2".into(),
        step: "list_exports".into(),
        message: "The peer did not answer".into(),
        action: "Check the link".into(),
        request_id: text("req-1"),
    };
    for body in [
        body.clone(),
        PeerErrorBody {
            request_id: None,
            ..body
        },
    ] {
        assert_eq!(
            to_value(&body).unwrap(),
            to_value(error_envelope(body.clone())).unwrap()
        );
    }
}

/// Error responses are written by the peer-protocol type; the dashboard reads the shared one.
#[tokio::test]
async fn error_responses_decode_as_the_shared_envelope() {
    let error = PeerError::InvalidRequest(PeerErrorDetail::new(
        "media-1",
        "save_grant",
        "Choose an area",
        "Select at least one area",
    ));
    let expected = error_envelope(error.body());
    let response = error.into_response();
    assert!(response.status().is_client_error());
    let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    let raw: Value = serde_json::from_slice(&bytes).unwrap();
    let envelope: PeerErrorEnvelope = serde_json::from_value(raw).unwrap();
    assert_eq!(envelope, expected);
    assert_eq!(envelope.step, "save_grant");
    assert!(!envelope.code.is_empty());
}
