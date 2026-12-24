use super::*;
use serde::de::DeserializeOwned;
use serde_json::{from_value, json, to_value, Value};
use std::fmt::Debug;

/// Reads `body` as the dashboard does and writes it as the server does.
fn assert_unchanged<T: Serialize + DeserializeOwned>(body: Value) {
    let typed: T = from_value(body.clone()).unwrap();
    assert_eq!(to_value(typed).unwrap(), body);
}

fn node() -> Value {
    json!({
        "id": "n1", "hostname": "laptop", "dns_name": "laptop.tail1234.ts.net.",
        "tailscale_ip": "100.64.0.2", "tailscale_ips": ["100.64.0.2", "fd7a::2"],
        "os": "linux", "online": true, "exit_node": false, "exit_node_option": true,
        "rx_bytes": u64::MAX, "tx_bytes": 0, "last_seen": "", "tags": ["tag:server"],
        "connection": "relay", "relay": "fra", "last_handshake": "2026-12-01T12:00:00Z",
        "key_expiry": "2027-01-15T10:00:00Z", "key_expired": false, "active": true,
        "primary_routes": ["10.0.0.0/8"],
    })
}

fn wireguard_peer() -> Value {
    json!({
        "name": "phone", "public_key": "peer-key", "persistent": true,
        "allowed_ips": "10.66.66.2/32, fd42::2/128", "endpoint": "198.51.100.1:51820",
        "persistent_keepalive": 25, "latest_handshake": "1764590400",
        "transfer_rx": "1024", "transfer_tx": "2048", "active": true,
    })
}

fn outline_key() -> Value {
    json!({
        "id": "1", "name": "Phone", "port": 443, "method": "chacha20-ietf-poly1305",
        "data_limit_bytes": null, "transfer_30d_bytes": 1024,
    })
}

#[test]
fn network_status_keeps_every_key_and_the_difference_between_null_and_absent() {
    let status = json!({
        "platform": "linux", "runner_available": true, "checked_at": "2026-12-01T12:00:00+00:00",
        "wireguard_available": true, "tailscale_available": true,
        "wireguard": {
            "installed": true, "state": "running", "interface": "wg0", "public_key": "server-key",
            "listen_port": "51820", "address": ["10.66.66.1/24"], "peers": [wireguard_peer()],
            "service_state": "active", "config_available": true, "next_ip": "10.66.66.3/32",
        },
        "tailscale": {
            "installed": true, "state": "running", "backend_state": "Running", "self": node(),
            "peers": [node()], "magic_dns": true, "magic_dns_suffix": "tail1234.ts.net",
            "version": "1.80.2", "health": ["warning"], "advertised_routes": ["10.0.0.0/8"],
            "accept_routes": true, "advertise_exit_node": false, "exit_node": "",
            "exit_node_allow_lan_access": false, "route_approval": "managed_in_admin_console",
            "service_state": "active", "tailnet_name": "example.org",
            "approved_routes": ["10.0.0.0/8"],
        },
    });
    assert_unchanged::<NetworkStatus>(status.clone());

    // Each of these keys can be missing, and two of them can also be null.
    let mut other = status;
    other["wireguard"]["next_ip"] = Value::Null;
    other["wireguard"]["error"] = json!("wg0 status failed");
    other["wireguard"]["state"] = json!("error");
    other["tailscale"]["tailnet_name"] = Value::Null;
    other["tailscale"]["self"] = Value::Null;
    other["tailscale"]["auth_url"] = json!("https://login.tailscale.com/a/synthetic");
    for key in ["approved_routes", "version", "magic_dns_suffix"] {
        other["tailscale"].as_object_mut().unwrap().remove(key);
    }
    assert_unchanged::<NetworkStatus>(other);
}

#[test]
fn the_other_network_bodies_are_unchanged() {
    assert_unchanged::<WireGuardPeerList>(json!({"peers": [wireguard_peer()]}));
    assert_unchanged::<WireGuardPeerChange>(json!({"message": "m", "peer": wireguard_peer()}));
    assert_unchanged::<WireGuardPeerChange>(json!({"message": "m", "peer": null}));
    assert_unchanged::<WireGuardKeyPair>(json!({"private_key": "a", "public_key": "b"}));
    assert_unchanged::<TailscalePeerList>(json!({"peers": [node()]}));
    assert_unchanged::<TailscaleConnectResponse>(json!({
        "message": "m", "auth_url": "https://login.tailscale.com/a/x", "backend_state": null,
    }));
    assert_unchanged::<TailscaleConnectResponse>(
        json!({"message": "m", "backend_state": "Running"}),
    );
    assert_unchanged::<TailscaleRoutesResponse>(json!({"message": "m", "routes": []}));
    assert_unchanged::<NetworkServiceResponse>(json!({"message": "m", "service_state": "active"}));
    assert_unchanged::<NetworkMessage>(json!({"message": "m"}));
    assert_unchanged::<NetworkDiagnostics>(json!({
        "provider": "wireguard", "service_state": "active", "logs": "line",
        "checks": [{"name": "Service", "detail": "active", "ok": true}, {"name": "UDP", "detail": "d"}],
    }));
}

#[test]
fn outline_bodies_are_unchanged() {
    assert_unchanged::<OutlineStatus>(json!({
        "installed": true, "service_state": "active", "configured": true,
        "server": {
            "name": "Outline", "server_id": "id", "version": "1.12.3",
            "created_at": "2026-12-01T12:00:00Z", "hostname_for_access_keys": "vpn.example.com",
            "port_for_new_access_keys": 443, "metrics_enabled": false,
            "access_key_data_limit_bytes": null,
        },
        "key_count": 2, "transfer_30d_bytes": 5,
    }));
    assert_unchanged::<OutlineStatus>(json!({
        "installed": true, "service_state": "failed", "configured": true, "server": null,
        "key_count": null, "transfer_30d_bytes": null, "error": "unreachable",
    }));
    assert_unchanged::<OutlineKeyList>(json!({"keys": [outline_key()]}));
    assert_unchanged::<OutlineCreatedKey>(json!({"key": outline_key(), "access_url": "ss://x"}));
    assert_unchanged::<OutlineCreatedKey>(json!({
        "key": outline_key(), "access_url": "ss://x", "warning": "OUTLINE_RENAME_FAILED",
    }));
    assert_unchanged::<OutlineAccessUrl>(json!({"access_url": "ss://x"}));
    assert_unchanged::<OutlineUpdatedKey>(json!({"key": outline_key()}));
    for changed in [
        json!({"id": "1", "name": "Tablet"}),
        json!({"id": "1", "data_limit_bytes": null}),
        json!({"id": "1", "data_limit_bytes": 5}),
    ] {
        assert_unchanged::<OutlineUpdatedKey>(
            json!({"key": changed, "partial": true, "warning": "OUTLINE_READBACK_FAILED"}),
        );
    }
}

#[test]
fn ingress_and_app_traffic_bodies_are_unchanged() {
    let config = json!({
        "appName": "jellyfin", "publicDomain": "media.example.com", "externalAccessEnabled": true,
        "listenPort": 8096, "tlsEnabled": true, "createdAt": "2026-12-01T12:00:00Z",
        "updatedAt": "2026-12-02T12:00:00.123456789Z",
    });
    let stored: AppIngressConfig = from_value(config.clone()).unwrap();
    // The server used to put the stored record itself into these two bodies.
    let body = IngressConfig::from(stored.clone());
    assert_eq!(
        to_value(IngressConfigList {
            configs: vec![body.clone()]
        })
        .unwrap(),
        json!({"configs": [stored]})
    );
    assert_eq!(
        to_value(IngressUpdateResponse {
            message: "m".into(),
            config: body,
        })
        .unwrap(),
        json!({"message": "m", "config": stored})
    );
    assert_unchanged::<IngressConfigList>(json!({"configs": [config]}));
    assert_unchanged::<AppTrafficReport>(json!({
        "days": 30, "status": "active", "measured_since": "2026-12-01T00:00:00Z",
        "apps": [
            {"id": "a", "name": "A", "rx_bytes": 1, "tx_bytes": 2, "rx_bytes_sec": 0.5, "tx_bytes_sec": 0.0},
            {"id": "b", "name": "b", "rx_bytes": 1, "tx_bytes": 2, "rx_bytes_sec": null, "tx_bytes_sec": null},
        ],
    }));
    assert_unchanged::<AppTrafficReport>(
        json!({"days": 1, "status": "starting", "measured_since": null, "apps": []}),
    );
}

#[test]
fn a_server_of_another_release_can_lack_fields_and_add_new_ones() {
    // v4.0.4 did not send the fields from `connection` on, and null for a time.
    let old: TailscaleNode = from_value(json!({
        "id": "n1", "hostname": "laptop", "dns_name": "", "tailscale_ip": "100.64.0.2",
        "tailscale_ips": ["100.64.0.2"], "os": "linux", "online": true, "exit_node": false,
        "exit_node_option": false, "rx_bytes": 1, "tx_bytes": 2, "last_seen": null, "tags": [],
    }))
    .unwrap();
    assert_eq!((old.last_seen.as_str(), old.rx_bytes), ("", 1));
    assert_eq!(old.connection, TailscaleConnection::default());

    let newer: NetworkStatus = from_value(json!({
        "platform": "linux", "new_field": {"a": 1},
        "wireguard": {"state": "paused", "new_field": []},
        "tailscale": {"state": "locked"},
    }))
    .unwrap();
    assert_eq!(newer.runner_available, None);
    assert_eq!(
        newer.wireguard.state,
        WireGuardState::Other("paused".into())
    );
    assert_eq!(newer.wireguard.next_ip, None);
    // A state this release does not know is passed on as it came.
    assert_eq!(to_value(&newer.wireguard.state).unwrap(), "paused");
    assert_eq!(newer.tailscale.state.as_str(), "locked");

    assert_eq!(
        from_value::<NetworkStatus>(json!({})).unwrap(),
        Default::default()
    );
    assert_eq!(
        from_value::<OutlineStatus>(json!({})).unwrap(),
        Default::default()
    );
    let ingress: IngressConfig = from_value(json!({"appName": "sonarr"})).unwrap();
    assert_eq!(
        (ingress.app_name.as_str(), ingress.created_at),
        ("sonarr", None)
    );
    let traffic: AppTrafficReport = from_value(json!({"status": "paused", "apps": []})).unwrap();
    assert_eq!(traffic.status, AppTrafficStatus::Other("paused".into()));
}

#[test]
fn a_renamed_list_or_row_id_is_an_error_rather_than_an_empty_page() {
    fn fails<T: DeserializeOwned + Debug>(body: Value) {
        assert!(from_value::<T>(body.clone()).is_err(), "{body}");
    }
    fails::<WireGuardPeerList>(json!({"items": []}));
    fails::<TailscalePeerList>(json!({"items": []}));
    fails::<OutlineKeyList>(json!({"items": []}));
    fails::<IngressConfigList>(json!({"items": []}));
    fails::<AppTrafficReport>(json!({"items": []}));
    fails::<NetworkDiagnostics>(json!({"items": []}));
    fails::<WireGuardPeer>(json!({"key": "k"}));
    fails::<TailscaleNode>(json!({"node_id": "n"}));
    fails::<OutlineKey>(json!({"key_id": "1"}));
    fails::<IngressConfig>(json!({"app_name": "sonarr"}));
    fails::<AppTraffic>(json!({"app_id": "a"}));
    fails::<OutlineAccessUrl>(json!({"url": "ss://x"}));
}

#[test]
fn debug_output_has_no_private_keys_or_access_links() {
    let secret = "synthetic-secret";
    let status: NetworkStatus = from_value(json!({"tailscale": {"auth_url": secret}})).unwrap();
    let keys: WireGuardKeyPair =
        from_value(json!({"private_key": secret, "public_key": "public"})).unwrap();
    let connect: TailscaleConnectResponse = from_value(json!({"auth_url": secret})).unwrap();
    let created: OutlineCreatedKey =
        from_value(json!({"key": outline_key(), "access_url": secret})).unwrap();
    let revealed: OutlineAccessUrl = from_value(json!({"access_url": secret})).unwrap();
    let all: [&dyn Debug; 5] = [&status, &keys, &connect, &created, &revealed];
    for value in all {
        for text in [format!("{value:?}"), format!("{value:#?}")] {
            assert!(text.contains("[REDACTED]"), "{text}");
            assert!(!text.contains(secret), "{text}");
        }
    }
    assert_eq!(to_value(&keys).unwrap()["private_key"], secret);
}

#[test]
fn an_outline_update_replaces_only_what_the_server_sent() {
    let mut key: OutlineKey = from_value(outline_key()).unwrap();
    let before = key.clone();
    let apply = |key: &mut OutlineKey, body: Value| {
        from_value::<OutlineUpdatedKey>(body)
            .unwrap()
            .key
            .apply_to(key);
    };
    apply(
        &mut key,
        json!({"key": {"id": "1", "data_limit_bytes": 5}, "partial": true}),
    );
    assert_eq!(
        key,
        OutlineKey {
            data_limit_bytes: Some(5),
            ..before.clone()
        }
    );
    apply(
        &mut key,
        json!({"key": {"id": "1", "data_limit_bytes": null}, "partial": true}),
    );
    assert_eq!(key, before);
    let full = json!({
        "id": "1", "name": "", "port": 8388, "method": "m", "data_limit_bytes": 9,
        "transfer_30d_bytes": null,
    });
    apply(&mut key, json!({"key": full}));
    assert_eq!(to_value(&key).unwrap(), full);
    assert_eq!(to_value(OutlineKeyFields::from(key)).unwrap(), full);
}

#[test]
fn requests_are_the_ones_the_dashboard_always_sent_and_reject_unknown_fields() {
    assert_eq!(
        to_value(WireGuardPeerRequest {
            public_key: "k".into(),
            persistent_keepalive: Some(25),
            ..Default::default()
        })
        .unwrap(),
        json!({"public_key": "k", "name": "", "allowed_ips": "", "endpoint": "", "persistent_keepalive": 25})
    );
    assert_eq!(
        to_value(TailscaleSettingsRequest {
            exit_node: Some(String::new()),
            ..Default::default()
        })
        .unwrap(),
        json!({"exit_node": ""})
    );
    assert_eq!(to_value(OutlineCreateKey::default()).unwrap(), json!({}));
    assert_eq!(
        to_value(OutlineUpdateKey {
            data_limit_bytes: Some(None),
            ..Default::default()
        })
        .unwrap(),
        json!({"data_limit_bytes": null})
    );
    assert_eq!(
        to_value(IngressUpdateRequest {
            tls_enabled: Some(true),
            ..Default::default()
        })
        .unwrap(),
        json!({"tlsEnabled": true})
    );
    let extra = json!({"args": ["--help"]});
    assert!(from_value::<WireGuardPeerRequest>(extra.clone()).is_err());
    assert!(from_value::<TailscaleConnectRequest>(extra.clone()).is_err());
    assert!(from_value::<TailscaleSettingsRequest>(extra.clone()).is_err());
    assert!(from_value::<OutlineCreateKey>(extra.clone()).is_err());
    assert!(from_value::<OutlineUpdateKey>(extra).is_err());
    assert!(from_value::<TailscaleRoutesRequest>(json!({})).is_err());
    assert!(from_value::<NetworkServiceRequest>(json!({})).is_err());
}
