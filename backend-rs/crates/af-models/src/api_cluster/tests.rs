//! Each expected body below is what the API sent before these types were shared, so a failure here
//! means the wire format changed.

use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;

#[track_caller]
fn assert_wire<T>(value: &T, expected: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + fmt::Debug,
{
    assert_eq!(serde_json::to_value(value).unwrap(), expected);
    assert_eq!(&serde_json::from_value::<T>(expected).unwrap(), value);
}

#[track_caller]
fn decode<T: DeserializeOwned>(body: Value) -> T {
    serde_json::from_value(body).unwrap()
}

fn text(value: &str) -> Option<String> {
    Some(value.to_string())
}

fn export() -> PeerExportView {
    PeerExportView {
        id: "exp-1".into(),
        link_id: "link-1".into(),
        path: "/srv/media".into(),
        writable: true,
        squash_uid: Some(1000),
        squash_gid: None,
        created_at: "2026-12-01T00:00:00Z".into(),
    }
}

fn export_json() -> Value {
    json!({
        "id": "exp-1",
        "link_id": "link-1",
        "path": "/srv/media",
        "writable": true,
        "squash_uid": 1000,
        "squash_gid": null,
        "created_at": "2026-12-01T00:00:00Z",
    })
}

fn mount() -> PeerMountView {
    PeerMountView {
        id: "mnt-1".into(),
        link_id: "link-1".into(),
        remote_path: "/srv/media".into(),
        mount_path: "/mnt/af-peers/media-2/media".into(),
        unit_name: "mnt-media.mount".into(),
        writable: false,
        purpose: "media".into(),
        state: "mounted".into(),
        last_error: None,
    }
}

fn mount_json() -> Value {
    json!({
        "id": "mnt-1",
        "link_id": "link-1",
        "remote_path": "/srv/media",
        "mount_path": "/mnt/af-peers/media-2/media",
        "unit_name": "mnt-media.mount",
        "writable": false,
        "purpose": "media",
        "state": "mounted",
        "last_error": null,
    })
}

fn link() -> PeerLinkView {
    PeerLinkView {
        id: "link-1".into(),
        name: "media-2".into(),
        wg_pubkey: "pub-2".into(),
        tunnel_ip: "fd00::2".into(),
        endpoint: "media-2.example".into(),
        wg_port: 51820,
        state: "active".into(),
        peer_version: text("4.1.0"),
        peer_protocol: Some(1),
        capabilities: vec!["storage".into()],
        compatibility: "limited".into(),
        missing_capabilities: vec!["transcode".into()],
        rtt_ms: Some(12.5),
        high_latency: false,
        last_ok_at: text("2026-12-01T00:00:00Z"),
        last_error: None,
        consecutive_failures: 0,
        pending_attempt_id: None,
        pending_expires_at: None,
        created_at: "2026-11-01T00:00:00Z".into(),
        updated_at: "2026-12-01T00:00:00Z".into(),
        grants: LinkGrantsView {
            inbound: Some(GrantSummaryView {
                id: "grant-1".into(),
                run_as_user_id: 1,
                access: AccessMap {
                    files: AccessLevel::Read,
                    updates: AccessLevel::Write,
                    ..AccessMap::none()
                },
                created_by: "admin".into(),
                created_at: "2026-11-01T00:00:00Z".into(),
            }),
            outbound: None,
        },
        exports: vec![export()],
        mounts: vec![mount()],
        transcode_worker: Some(PeerTranscodeWorkerView {
            link_id: "link-1".into(),
            enabled: true,
            weight: 10,
            max_jobs: 2,
            ffmpeg_version: text("7.1.3"),
            encoders: text("[\"h264_vaapi\"]"),
            render_node: text("/dev/dri/renderD128"),
            parity_ok: true,
            parity_error: None,
        }),
    }
}

fn link_json() -> Value {
    json!({
        "id": "link-1",
        "name": "media-2",
        "wg_pubkey": "pub-2",
        "tunnel_ip": "fd00::2",
        "endpoint": "media-2.example",
        "wg_port": 51820,
        "state": "active",
        "peer_version": "4.1.0",
        "peer_protocol": 1,
        "capabilities": ["storage"],
        "compatibility": "limited",
        "missing_capabilities": ["transcode"],
        "rtt_ms": 12.5,
        "high_latency": false,
        "last_ok_at": "2026-12-01T00:00:00Z",
        "last_error": null,
        "consecutive_failures": 0,
        "pending_attempt_id": null,
        "pending_expires_at": null,
        "created_at": "2026-11-01T00:00:00Z",
        "updated_at": "2026-12-01T00:00:00Z",
        "grants": {
            "inbound": {
                "id": "grant-1",
                "run_as_user_id": 1,
                "access": {
                    "services": "none",
                    "marketplace": "none",
                    "settings": "none",
                    "files": "read",
                    "users": "none",
                    "network": "none",
                    "updates": "write",
                    "transcoding": "none",
                },
                "created_by": "admin",
                "created_at": "2026-11-01T00:00:00Z",
            },
            "outbound": null,
        },
        "exports": [export_json()],
        "mounts": [mount_json()],
        "transcode_worker": {
            "link_id": "link-1",
            "enabled": true,
            "weight": 10,
            "max_jobs": 2,
            "ffmpeg_version": "7.1.3",
            "encoders": "[\"h264_vaapi\"]",
            "render_node": "/dev/dri/renderD128",
            "parity_ok": true,
            "parity_error": null,
        },
    })
}

#[test]
fn peers_snapshot_keeps_its_wire_format() {
    assert_wire(
        &PeersSnapshot {
            identity: Some(PeerIdentityView {
                wg_pubkey: "pub-1".into(),
                tunnel_ip: "fd00::1".into(),
                wg_port: 51820,
                listen_port: 51821,
                created_at: "2026-11-01T00:00:00Z".into(),
            }),
            peer_protocol: 1,
            capabilities: vec!["storage".into()],
            rtt_warn_ms: 80.0,
            peers: vec![link()],
            pairing_windows: vec![PairingWindowSummary {
                id: "win-1".into(),
                expires_at: 1_800_000_000,
            }],
            pairing_attempts: vec![PairingAttemptView {
                id: "att-1".into(),
                window_id: text("win-1"),
                remote_name: text("media-3"),
                remote_pubkey: text("pub-3"),
                remote_tunnel_ip: text("fd00::3"),
                remote_endpoint: None,
                source_ip: text("192.0.2.3"),
                status: "pending".into(),
                comparison_code: text("123-456"),
                expires_at: 1_800_000_000,
                created_at: "2026-12-01T00:00:00Z".into(),
            }],
            detected_endpoints: vec![DetectedEndpointView {
                interface: "eth0".into(),
                address: "192.0.2.1".into(),
                family: "ipv4".into(),
                recommended: true,
            }],
        },
        json!({
            "identity": {
                "wg_pubkey": "pub-1",
                "tunnel_ip": "fd00::1",
                "wg_port": 51820,
                "listen_port": 51821,
                "created_at": "2026-11-01T00:00:00Z",
            },
            "peer_protocol": 1,
            "capabilities": ["storage"],
            "rtt_warn_ms": 80.0,
            "peers": [link_json()],
            "pairing_windows": [{ "id": "win-1", "expires_at": 1_800_000_000 }],
            "pairing_attempts": [{
                "id": "att-1",
                "window_id": "win-1",
                "remote_name": "media-3",
                "remote_pubkey": "pub-3",
                "remote_tunnel_ip": "fd00::3",
                "remote_endpoint": null,
                "source_ip": "192.0.2.3",
                "status": "pending",
                "comparison_code": "123-456",
                "expires_at": 1_800_000_000,
                "created_at": "2026-12-01T00:00:00Z",
            }],
            "detected_endpoints": [{
                "interface": "eth0",
                "address": "192.0.2.1",
                "family": "ipv4",
                "recommended": true,
            }],
        }),
    );

    // An unlinked server sends its missing identity, and a link without a worker sends its missing
    // worker, as explicit nulls.
    let unlinked = serde_json::to_value(PeersSnapshot::default()).unwrap();
    assert_eq!(unlinked["identity"], Value::Null);
    assert!(unlinked.as_object().unwrap().contains_key("identity"));
    let bare = serde_json::to_value(PeerLinkView::default()).unwrap();
    assert!(bare.as_object().unwrap().contains_key("transcode_worker"));
    assert_eq!(bare["grants"], json!({ "inbound": null, "outbound": null }));
}

#[test]
fn link_and_grant_mutations_keep_their_wire_format() {
    assert_wire(
        &UpdateEndpointRequest {
            endpoint: "media-2.example".into(),
            wg_port: Some(51820),
        },
        json!({ "endpoint": "media-2.example", "wg_port": 51820 }),
    );
    assert_wire(
        &UpdateEndpointRequest {
            endpoint: "media-2.example".into(),
            wg_port: None,
        },
        json!({ "endpoint": "media-2.example" }),
    );
    assert_wire(
        &UpdateEndpointResponse {
            peer: link(),
            updated: true,
        },
        json!({ "peer": link_json(), "updated": true }),
    );
    assert_wire(
        &RevokePeerResponse {
            revoked: true,
            link_id: "link-1".into(),
            name: "media-2".into(),
            notice_delivered: false,
        },
        json!({
            "revoked": true,
            "link_id": "link-1",
            "name": "media-2",
            "notice_delivered": false,
        }),
    );
    assert_wire(
        &SaveGrantRequest {
            access: AccessMap::read_only_all(),
        },
        json!({
            "access": {
                "services": "read",
                "marketplace": "read",
                "settings": "read",
                "files": "read",
                "users": "read",
                "network": "read",
                "updates": "read",
                "transcoding": "read",
            },
        }),
    );
    assert_wire(
        &SendGrantOfferResponse { sent: true },
        json!({ "sent": true }),
    );
}

#[test]
fn pairing_bodies_keep_their_wire_format() {
    assert_wire(&OpenPairingWindowRequest::default(), json!({}));
    assert_wire(
        &OpenPairingWindowRequest {
            endpoint: text("media-1.example"),
            https_url: text("https://media-1.example"),
            wg_port: Some(51820),
        },
        json!({
            "endpoint": "media-1.example",
            "https_url": "https://media-1.example",
            "wg_port": 51820,
        }),
    );
    assert_wire(
        &OpenPairingWindowResponse {
            window_id: "win-1".into(),
            expires_at: 1_800_000_000,
            ttl_seconds: 600,
            pairing_string: "AF1.pairing".into(),
            https_url: "https://media-1.example".into(),
            endpoint: "media-1.example".into(),
            wg_port: 51820,
            tunnel_ip: "fd00::1".into(),
            wg_pubkey: "pub-1".into(),
        },
        json!({
            "window_id": "win-1",
            "expires_at": 1_800_000_000,
            "ttl_seconds": 600,
            "pairing_string": "AF1.pairing",
            "https_url": "https://media-1.example",
            "endpoint": "media-1.example",
            "wg_port": 51820,
            "tunnel_ip": "fd00::1",
            "wg_pubkey": "pub-1",
        }),
    );
    assert_wire(
        &CloseAllPairingWindowsResponse { closed: 2 },
        json!({ "closed": 2 }),
    );
    assert_wire(
        &ClosePairingWindowResponse {
            closed: true,
            window_id: "win-1".into(),
        },
        json!({ "closed": true, "window_id": "win-1" }),
    );
    assert_wire(
        &StartPairingRequest {
            pairing_string: "AF1.pairing".into(),
            name: text("media-2"),
            endpoint: None,
            local_name: None,
        },
        json!({ "pairing_string": "AF1.pairing", "name": "media-2" }),
    );
    assert_wire(
        &StartPairingResponse {
            link_id: "link-1".into(),
            attempt_id: "att-1".into(),
            name: "media-2".into(),
            remote_server_name: "media-2".into(),
            comparison_code: "123-456".into(),
            expires_at: 1_800_000_000,
            state: "pending".into(),
        },
        json!({
            "link_id": "link-1",
            "attempt_id": "att-1",
            "name": "media-2",
            "remote_server_name": "media-2",
            "comparison_code": "123-456",
            "expires_at": 1_800_000_000,
            "state": "pending",
        }),
    );
    assert_wire(&ConfirmPairingRequest::default(), json!({}));
    let confirmed = ConfirmPairingResponse {
        link_id: "link-1".into(),
        name: "media-2".into(),
        state: "active".into(),
        attempt_id: "att-1".into(),
        confirmed: true,
        rtt_ms: Some(3.5),
    };
    assert_wire(
        &confirmed,
        json!({
            "link_id": "link-1",
            "name": "media-2",
            "state": "active",
            "attempt_id": "att-1",
            "confirmed": true,
            "rtt_ms": 3.5,
        }),
    );
    // Repeating a finished confirmation always answered without the key, not with a null.
    assert_wire(
        &ConfirmPairingResponse {
            rtt_ms: None,
            ..confirmed
        },
        json!({
            "link_id": "link-1",
            "name": "media-2",
            "state": "active",
            "attempt_id": "att-1",
            "confirmed": true,
        }),
    );
    assert_wire(
        &CancelPairingResponse {
            cancelled: true,
            attempt_id: "att-1".into(),
        },
        json!({ "cancelled": true, "attempt_id": "att-1" }),
    );
}

#[test]
fn storage_bodies_keep_their_wire_format() {
    assert_wire(
        &PeerExportListResponse {
            exports: vec![export()],
        },
        json!({ "exports": [export_json()] }),
    );
    assert_wire(
        &CreatePeerExportRequest {
            path: "/srv/media".into(),
            writable: true,
        },
        json!({ "path": "/srv/media", "writable": true }),
    );
    assert_wire(
        &CreatePeerExportResponse { export: export() },
        json!({ "export": export_json() }),
    );
    assert_wire(
        &DeletePeerExportRequest {
            export_id: "exp-1".into(),
        },
        json!({ "export_id": "exp-1" }),
    );
    let listing = PeerMountListResponse {
        mounts: vec![mount()],
        available_exports: vec![export()],
        exports_error: None,
    };
    assert_wire(
        &listing,
        json!({ "mounts": [mount_json()], "available_exports": [export_json()] }),
    );
    assert_wire(
        &PeerMountListResponse {
            available_exports: Vec::new(),
            exports_error: Some(PeerErrorEnvelope {
                code: "peer_unreachable".into(),
                server: "media-2".into(),
                step: "list_exports".into(),
                message: "The peer did not answer".into(),
                action: "Check the link".into(),
                request_id: None,
            }),
            ..listing
        },
        json!({
            "mounts": [mount_json()],
            "available_exports": [],
            "exports_error": {
                "code": "peer_unreachable",
                "server": "media-2",
                "step": "list_exports",
                "message": "The peer did not answer",
                "action": "Check the link",
            },
        }),
    );
    assert_wire(
        &CreatePeerMountRequest {
            export_id: "exp-1".into(),
            writable: false,
        },
        json!({ "export_id": "exp-1", "writable": false }),
    );
    assert_wire(
        &CreatePeerMountResponse { mount: mount() },
        json!({ "mount": mount_json() }),
    );
    assert_wire(
        &DeletePeerMountRequest {
            mount_id: "mnt-1".into(),
        },
        json!({ "mount_id": "mnt-1" }),
    );
}

fn transcode_config_json() -> Value {
    let local = json!({
        "server_name": "media-1",
        "ffmpeg_version": "7.1.3",
        "package_name": "jellyfin-ffmpeg7",
        "package_version": "7.1.3-1",
        "encoders": ["h264_vaapi"],
        "hw_decoders": ["hevc"],
        "hw_encoders_verified": true,
        "cpu_usage_pct": 12.5,
        "vulkan_compute": true,
        "vulkan_video_decode_codecs": ["h264"],
        "render_nodes": [
            { "path": "/dev/dri/renderD128" },
            {
                "path": "/dev/dri/renderD129",
                "vendor_id": "0x8086",
                "vendor": "intel",
                "vaapi_driver": "iHD",
                "vaapi_decode_codecs": ["hevc"],
                "vaapi_encode_codecs": ["h264"],
                "supports_vpp": true,
            },
        ],
        "primary_render_node": "/dev/dri/renderD129",
        "transcoding_temp_path": "/var/cache/jellyfin/transcodes",
        "tmp_dir": "/tmp",
    });
    let worker = json!({
        "link_id": "link-1",
        "peer_name": "media-2",
        "link_state": "active",
        "compatibility": "compatible",
        "supports_transcode": true,
        "has_transcode_write_grant": true,
        "has_updates_write_grant": false,
        "enabled": true,
        "eligible": false,
        "ineligible_reason": "Version mismatch",
        "weight": 10,
        "max_jobs": 4,
        "worker_max_jobs": 3,
        "effective_max_jobs": 3,
        "active_jobs": 0,
        "unhealthy_until": null,
        "worker_socket_ready": true,
        "ffmpeg_version": "7.1.2",
        "package_version": "7.1.2-1",
        "ffmpeg_mismatch": true,
        "ffmpeg_mismatch_message": "Update media-2",
        "align_target": "peer",
        "encoders": ["h264_nvenc"],
        "hw_decoders": [],
        "hw_encoders_verified": false,
        "gpu_usage_pct": 40.0,
        "rtt_ms": 3.5,
        "render_node": null,
        "parity_ok": true,
        "parity_error": null,
    });
    json!({
        "enabled": true,
        "apps": [{
            "app": "jellyfin",
            "display_name": "Jellyfin",
            "installed": true,
            "enabled": true,
            "shim_active": true,
            "transcode_dir": "/var/cache/jellyfin/transcodes",
            "restart_required": false,
            "env_access_issue": null,
            "shim_access_issue": null,
            "running_ffmpeg": "/usr/lib/aetherflow/ffmpeg",
        }],
        "worker_service_enabled": true,
        "worker_service_active": true,
        "dispatcher_active": true,
        "dispatcher_socket": "/run/aetherflow/dispatch.sock",
        "shim_installed": true,
        "shim_path": "/usr/lib/aetherflow/ffmpeg",
        "jellyfin_dropin_enabled": true,
        "jellyfin_reported_ffmpeg": null,
        "jellyfin_running_ffmpeg": "/usr/lib/aetherflow/ffmpeg",
        "shim_access_issue": null,
        "transcode_env_path": "/etc/aetherflow/transcode.env",
        "transcode_env_access_issue": null,
        "jellyfin_restart_required": false,
        "api_restart_scheduled": false,
        "dispatch_policy": "remote_first",
        "local_max_jobs": 2,
        "local_max_cpu_jobs": 1,
        "local_active_jobs": 1,
        "local_active_gpu_jobs": 1,
        "local_active_cpu_jobs": 0,
        "local": local,
        "workers": [worker],
        "recent_jobs": [{
            "id": "job-1",
            "link_id": null,
            "peer_name": null,
            "started_at": "2026-12-01T00:00:00Z",
            "ended_at": null,
            "exit_code": null,
            "request_id": "req-1",
            "ran_locally": true,
            "source_app": "jellyfin",
        }],
        "parity_result": {
            "link_id": "link-1",
            "ok": false,
            "elapsed_ms": 1200,
            "error": "Checksum differs",
        },
    })
}

#[test]
fn transcode_config_keeps_its_wire_format() {
    let expected = TranscodeConfigResponse {
        enabled: true,
        apps: vec![TranscodeAppView {
            app: "jellyfin".into(),
            display_name: "Jellyfin".into(),
            installed: true,
            enabled: true,
            shim_active: true,
            transcode_dir: "/var/cache/jellyfin/transcodes".into(),
            restart_required: false,
            env_access_issue: None,
            shim_access_issue: None,
            running_ffmpeg: text("/usr/lib/aetherflow/ffmpeg"),
        }],
        worker_service_enabled: true,
        worker_service_active: true,
        dispatcher_active: true,
        dispatcher_socket: "/run/aetherflow/dispatch.sock".into(),
        shim_installed: true,
        shim_path: "/usr/lib/aetherflow/ffmpeg".into(),
        jellyfin_dropin_enabled: true,
        jellyfin_reported_ffmpeg: None,
        jellyfin_running_ffmpeg: text("/usr/lib/aetherflow/ffmpeg"),
        shim_access_issue: None,
        transcode_env_path: text("/etc/aetherflow/transcode.env"),
        transcode_env_access_issue: None,
        jellyfin_restart_required: false,
        api_restart_scheduled: false,
        dispatch_policy: "remote_first".into(),
        local_max_jobs: 2,
        local_max_cpu_jobs: 1,
        local_active_jobs: 1,
        local_active_gpu_jobs: Some(1),
        local_active_cpu_jobs: Some(0),
        local: LocalTranscodeInfoView {
            server_name: "media-1".into(),
            ffmpeg_version: text("7.1.3"),
            package_name: text("jellyfin-ffmpeg7"),
            package_version: text("7.1.3-1"),
            encoders: vec!["h264_vaapi".into()],
            hw_decoders: vec!["hevc".into()],
            hw_encoders_verified: true,
            cpu_usage_pct: Some(12.5),
            vulkan_compute: Some(true),
            vulkan_video_decode_codecs: vec!["h264".into()],
            render_nodes: vec![
                TranscodeRenderNodeView {
                    path: "/dev/dri/renderD128".into(),
                    ..Default::default()
                },
                TranscodeRenderNodeView {
                    path: "/dev/dri/renderD129".into(),
                    vendor_id: text("0x8086"),
                    vendor: text("intel"),
                    vaapi_driver: text("iHD"),
                    vaapi_decode_codecs: vec!["hevc".into()],
                    vaapi_encode_codecs: vec!["h264".into()],
                    supports_vpp: true,
                },
            ],
            primary_render_node: text("/dev/dri/renderD129"),
            transcoding_temp_path: "/var/cache/jellyfin/transcodes".into(),
            tmp_dir: "/tmp".into(),
            ..Default::default()
        },
        workers: vec![TranscodeWorkerView {
            link_id: "link-1".into(),
            peer_name: "media-2".into(),
            link_state: "active".into(),
            compatibility: "compatible".into(),
            supports_transcode: true,
            has_transcode_write_grant: true,
            enabled: true,
            ineligible_reason: text("Version mismatch"),
            weight: 10,
            max_jobs: 4,
            worker_max_jobs: Some(3),
            effective_max_jobs: 3,
            worker_socket_ready: Some(true),
            ffmpeg_version: text("7.1.2"),
            package_version: text("7.1.2-1"),
            ffmpeg_mismatch: true,
            ffmpeg_mismatch_message: text("Update media-2"),
            align_target: text("peer"),
            encoders: vec!["h264_nvenc".into()],
            gpu_usage_pct: Some(40.0),
            rtt_ms: Some(3.5),
            parity_ok: true,
            ..Default::default()
        }],
        recent_jobs: vec![TranscodeJobView {
            id: "job-1".into(),
            started_at: "2026-12-01T00:00:00Z".into(),
            request_id: text("req-1"),
            ran_locally: true,
            source_app: text("jellyfin"),
            ..Default::default()
        }],
        parity_result: Some(ParityTestResultView {
            link_id: "link-1".into(),
            ok: false,
            elapsed_ms: 1200,
            error: text("Checksum differs"),
        }),
    };
    assert_wire(&expected, transcode_config_json());
}

#[test]
fn transcode_update_keeps_its_wire_format_and_rejects_unknown_keys() {
    assert_wire(&UpdateTranscodeConfigRequest::default(), json!({}));
    assert_wire(
        &UpdateTranscodeConfigRequest {
            enabled: Some(true),
            apps: Some(BTreeMap::from([(
                "silo".to_string(),
                UpdateTranscodeAppRequest { enabled: false },
            )])),
            dispatch_policy: text("balanced"),
            local_max_jobs: Some(2),
            local_max_cpu_jobs: Some(1),
            workers: Some(vec![UpdateTranscodeWorkerRequest {
                link_id: "link-1".into(),
                enabled: true,
                weight: 10,
                max_jobs: 4,
            }]),
            run_parity_test_link_id: text("link-1"),
            ..Default::default()
        },
        json!({
            "enabled": true,
            "apps": { "silo": { "enabled": false } },
            "dispatch_policy": "balanced",
            "local_max_jobs": 2,
            "local_max_cpu_jobs": 1,
            "workers": [{ "link_id": "link-1", "enabled": true, "weight": 10, "max_jobs": 4 }],
            "run_parity_test_link_id": "link-1",
        }),
    );
    assert!(
        serde_json::from_value::<UpdateTranscodeConfigRequest>(json!({ "local_jobs": 2 })).is_err()
    );
}

#[test]
fn requests_reject_unknown_keys_and_missing_required_ones() {
    fn rejects<T: DeserializeOwned>(body: Value) -> bool {
        serde_json::from_value::<T>(body).is_err()
    }
    assert!(rejects::<UpdateEndpointRequest>(
        json!({ "endpoint": "a", "x": 1 })
    ));
    assert!(rejects::<UpdateEndpointRequest>(json!({ "wg_port": 1 })));
    assert!(rejects::<SaveGrantRequest>(
        json!({ "access": { "everything": "write" } })
    ));
    assert!(rejects::<SaveGrantRequest>(
        json!({ "access": { "files": "owner" } })
    ));
    assert!(rejects::<OpenPairingWindowRequest>(json!({ "port": 1 })));
    assert!(rejects::<StartPairingRequest>(json!({ "name": "media-2" })));
    assert!(rejects::<ConfirmPairingRequest>(
        json!({ "alias": "media-2" })
    ));
    assert!(rejects::<CreatePeerExportRequest>(
        json!({ "path": "/a", "mode": "rw" })
    ));
    assert!(rejects::<DeletePeerExportRequest>(json!({})));
    assert!(rejects::<CreatePeerMountRequest>(
        json!({ "writable": true })
    ));
    assert!(rejects::<DeletePeerMountRequest>(json!({ "id": "mnt-1" })));
    // Write access stays opt-in when the key is absent.
    assert!(!decode::<CreatePeerExportRequest>(json!({ "path": "/a" })).writable);
    assert!(!decode::<CreatePeerMountRequest>(json!({ "export_id": "a" })).writable);
}

#[test]
fn responses_accept_older_and_newer_servers() {
    // A v4.0.0 configuration: no app list, no separate CPU cap, no per-resource counts.
    let mut old = transcode_config_json();
    let body = old.as_object_mut().unwrap();
    for key in [
        "apps",
        "dispatch_policy",
        "local_max_jobs",
        "local_max_cpu_jobs",
        "local_active_jobs",
        "local_active_gpu_jobs",
        "local_active_cpu_jobs",
        "parity_result",
        "transcode_env_path",
    ] {
        body.remove(key).unwrap();
    }
    let config: TranscodeConfigResponse = decode(old);
    assert!(config.enabled);
    assert!(config.apps.is_empty());
    assert_eq!(config.local_max_cpu_jobs, 0);
    assert_eq!(config.local_active_gpu_jobs, None);

    // A newer server: unknown keys, an unknown app, area, access level and state.
    let mut new = link_json();
    new["quota_bytes"] = json!(1);
    new["state"] = json!("hibernating");
    new["grants"]["inbound"]["access"]["backups"] = json!("write");
    new["grants"]["inbound"]["access"]["files"] = json!("append");
    new["exports"][0]["protocol"] = json!("smb");
    let link: PeerLinkView = decode(new);
    assert_eq!(link.state, "hibernating");
    let access = link.grants.inbound.unwrap().access;
    assert_eq!(
        access.files,
        AccessLevel::None,
        "unknown levels grant nothing"
    );
    assert_eq!(access.updates, AccessLevel::Write);

    let app: TranscodeAppView = decode(json!({ "app": "vod-server", "enabled": true }));
    assert_eq!(app.app, "vod-server");
}

#[test]
fn a_negative_stored_worker_limit_does_not_fail_the_whole_response() {
    let mut body = transcode_config_json();
    body["workers"][0]["max_jobs"] = json!(-1);
    body["workers"][0]["weight"] = json!(-5);
    let config: TranscodeConfigResponse = decode(body);
    assert_eq!(config.workers[0].max_jobs, -1);
    assert_eq!(config.workers[0].weight, -5);
}

#[test]
fn wrong_types_and_missing_codes_are_errors() {
    assert!(serde_json::from_value::<PeersSnapshot>(json!({ "peers": {} })).is_err());
    assert!(serde_json::from_value::<PeerLinkView>(json!({ "wg_port": "51820" })).is_err());
    // An empty code would look like a finished step, so these keys are required.
    assert!(
        serde_json::from_value::<OpenPairingWindowResponse>(json!({ "window_id": "w" })).is_err()
    );
    assert!(serde_json::from_value::<StartPairingResponse>(
        json!({ "link_id": "l", "attempt_id": "a" })
    )
    .is_err());
}

#[test]
fn access_maps_are_strict_outside_responses() {
    assert!(AccessMap::from_json(r#"{"files":"read"}"#).is_ok());
    assert!(AccessMap::from_json(r#"{"files":"append"}"#).is_err());
    assert!(AccessMap::from_json(r#"{"backups":"read"}"#).is_err());
}

#[test]
fn debug_output_hides_pairing_secrets() {
    let secret = "123-456";
    let shown = [
        format!(
            "{:?}",
            OpenPairingWindowResponse {
                pairing_string: secret.into(),
                ..Default::default()
            }
        ),
        format!(
            "{:?}",
            StartPairingRequest {
                pairing_string: secret.into(),
                name: None,
                endpoint: None,
                local_name: None,
            }
        ),
        format!(
            "{:?}",
            StartPairingResponse {
                comparison_code: secret.into(),
                ..Default::default()
            }
        ),
        format!(
            "{:?}",
            PairingAttemptView {
                comparison_code: text(secret),
                ..Default::default()
            }
        ),
    ];
    for output in shown {
        assert!(!output.contains(secret), "{output}");
    }
}
