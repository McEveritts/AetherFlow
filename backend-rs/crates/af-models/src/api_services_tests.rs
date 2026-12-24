use super::*;
use serde::de::DeserializeOwned;
use serde_json::{from_value, json, to_value, Value};

/// Checks a body against the JSON the handlers sent before these types existed,
/// in both directions.
fn same_wire<T: Serialize + DeserializeOwned + PartialEq + fmt::Debug>(typed: T, before: Value) {
    assert_eq!(to_value(&typed).unwrap(), before);
    assert_eq!(from_value::<T>(before).unwrap(), typed);
}

fn text(value: &str) -> String {
    value.to_string()
}

#[test]
fn an_idle_service_sends_only_the_fields_that_are_always_present() {
    same_wire(
        ServiceStatusItem {
            status: text("stopped"),
            uptime: text("Inactive"),
            version: text("system"),
            managed_by: text("systemd"),
            process: text("sonarr"),
            ..Default::default()
        },
        json!({
            "status": "stopped", "uptime": "Inactive", "version": "system",
            "managed_by": "systemd", "process": "sonarr",
            "external_access_enabled": false, "tls_enabled": false,
        }),
    );
}

#[test]
fn a_logged_service_does_not_contain_its_api_key() {
    let service = ServiceStatusItem {
        id: text("sonarr"),
        api_key: text("SYNTHETIC_API_KEY"),
        ..Default::default()
    };
    let update = TelemetryUpdate {
        system: SystemMetrics::default(),
        services: Some(ServiceInventory::from([(text("Sonarr"), service)])),
    };
    let logged = format!("{update:?}");
    assert!(logged.contains("sonarr"));
    assert!(!logged.contains("SYNTHETIC_API_KEY"));
    assert!(serde_json::to_string(&update)
        .unwrap()
        .contains("SYNTHETIC_API_KEY"));
}

#[test]
fn service_responses_keep_their_wire_format() {
    same_wire(
        ServiceControlReceipt {
            message: text("Service control command executed successfully"),
            status: text("completed"),
            service: text("sonarr"),
            action: text("restart"),
            job_unit: None,
        },
        json!({
            "message": "Service control command executed successfully", "status": "completed",
            "service": "sonarr", "action": "restart", "job_unit": null,
        }),
    );
    same_wire(
        ServiceLogs {
            count: 1,
            logs: vec![ServiceLogEntry {
                timestamp: text("2026-12-01T10:00:00+0000"),
                source: text("journald"),
                service: text("sonarr[812]"),
                level: text("WARN"),
                message: text("warning: slow query"),
            }],
        },
        json!({"count": 1, "logs": [{
            "timestamp": "2026-12-01T10:00:00+0000", "source": "journald",
            "service": "sonarr[812]", "level": "WARN", "message": "warning: slow query",
        }]}),
    );
    assert_eq!(
        to_value(OutlineManagerConfig {
            manager_config: text("{}")
        })
        .unwrap(),
        json!({"manager_config": "{}"})
    );
    same_wire(
        DiagnosticFailure {
            code: text("STATUS_UNAVAILABLE"),
            message: text("retry"),
            error_id: None,
        },
        json!({"code": "STATUS_UNAVAILABLE", "message": "retry", "error_id": null}),
    );
    assert_eq!(to_value(AppLaunchTicket::default()).unwrap(), json!({}));
    assert_eq!(
        to_value(AppLaunchTicket {
            ticket: Some(text("t"))
        })
        .unwrap(),
        json!({"ticket": "t"})
    );
}

#[test]
fn log_stream_frames_keep_their_wire_format() {
    let entry = LogStreamEntry {
        timestamp: text("2026-12-01T10:00:00+0000"),
        source: text("journald"),
        unit: text("sonarr"),
        priority: text("info"),
        message: text("ready"),
        hostname: Some(text("media")),
    };
    same_wire(
        LiveFrame::new(LOG_ENTRY_EVENT, entry.clone()),
        json!({"type": "LOG_ENTRY", "data": {
            "timestamp": "2026-12-01T10:00:00+0000", "source": "journald", "unit": "sonarr",
            "priority": "info", "message": "ready", "hostname": "media",
        }}),
    );
    // The greeting has no host name key at all.
    let greeting = LogStreamEntry {
        hostname: None,
        ..entry
    };
    assert!(to_value(greeting).unwrap().get("hostname").is_none());
}

#[test]
fn telemetry_frames_need_metrics_but_not_services() {
    let update: LiveFrame<TelemetryUpdate> =
        from_value(json!({"type": "METRICS_UPDATE", "data": {"system": {}, "services": null}}))
            .unwrap();
    assert_eq!(update.data.services, None);
    // A server that calls the metrics something else must not read as an idle host.
    assert!(from_value::<TelemetryUpdate>(json!({"metrics": {}, "services": {}})).is_err());

    let metrics = SystemMetrics {
        cpu_usage: 12.5,
        ..Default::default()
    };
    let inventory = ServiceInventory::new();
    assert_eq!(
        to_value(LiveFrame::new(
            METRICS_UPDATE_EVENT,
            TelemetryUpdate {
                system: &metrics,
                services: Some(&inventory),
            },
        ))
        .unwrap(),
        json!({"type": "METRICS_UPDATE", "data": {
            "system": to_value(&metrics).unwrap(), "services": {},
        }})
    );
}

#[test]
fn an_unknown_field_or_state_from_another_release_does_not_fail_the_inventory() {
    let inventory: ServiceInventory = from_value(json!({
        "Sonarr": {"id": "sonarr", "status": "hibernating", "shard": 3},
        "Radarr": {},
    }))
    .unwrap();
    assert_eq!(inventory["Sonarr"].status, "hibernating");
    assert_eq!(
        inventory["Radarr"],
        ServiceStatusItem {
            tls_enabled: true,
            ..Default::default()
        }
    );
    // A renamed or retyped field is a mismatch and must be reported.
    assert!(from_value::<ServiceInventory>(json!({"Sonarr": {"status": 1}})).is_err());
}

#[test]
fn blueprints_keep_their_wire_format() {
    let view = BlueprintStatusView {
        blueprint: AppBlueprint {
            app_name: text("sonarr"),
            service_name: text("sonarr"),
            default_port: 8989,
            supports_dynamic_port: true,
            fallback_port_range: [17000, 19999],
            dependencies: vec![text("prowlarr")],
            ..Default::default()
        },
        active_port: 8989,
        ..Default::default()
    };
    same_wire(
        BlueprintList {
            blueprints: vec![view],
        },
        json!({"blueprints": [{
            "app_name": "sonarr", "service_name": "sonarr", "default_port": 8989,
            "supports_dynamic_port": true, "fallback_port_range": [17000, 19999],
            "is_network_app": false, "dependencies": ["prowlarr"], "active_port": 8989,
            "port_reassigned": false, "external_access_enabled": false, "tls_enabled": false,
        }]}),
    );
    // Missing port settings keep the values the server always used for them.
    let sparse: AppBlueprint = from_value(json!({"app_name": "x"})).unwrap();
    assert!(sparse.supports_dynamic_port);
    assert_eq!(sparse.fallback_port_range, MARKETPLACE_FALLBACK_PORT_RANGE);
}

#[test]
fn blueprint_sync_failures_keep_their_wire_format() {
    let result = BlueprintSetupResult {
        app_name: text("sonarr"),
        unprivileged_skips: vec![text("/etc/sonarr/config.xml")],
        ..Default::default()
    };
    let result_json = json!({
        "app_name": "sonarr", "service_name": "", "allocated_port": 0, "default_port": 0,
        "port_reassigned": false, "internal_domain": "", "external_access_enabled": false,
        "config_applied": false, "unprivileged_skips": ["/etc/sonarr/config.xml"],
        "ingress_synced": false, "hosts_synced": false, "network_dns_synced": false,
    });
    same_wire(
        BlueprintSyncFailure {
            code: text("BLUEPRINT_SYNC_FAILED"),
            message: text("stopped"),
            error_id: Some(text("id-1")),
            failed_phase: text("ingress"),
            partial_commit: true,
            retryable: true,
            result: result.clone(),
            ..Default::default()
        },
        json!({
            "code": "BLUEPRINT_SYNC_FAILED", "message": "stopped", "error_id": "id-1",
            "failed_phase": "ingress", "partial_commit": true, "retryable": true,
            "result": result_json,
        }),
    );
    // Skipped host writes repeat both lists, even when one of them is empty.
    same_wire(
        BlueprintSyncFailure {
            code: text("BLUEPRINT_HOST_WRITE_SKIPPED"),
            message: text("skipped"),
            failed_phase: text("hosts"),
            retryable: true,
            unprivileged_skips: Some(result.unprivileged_skips.clone()),
            warnings: Some(Vec::new()),
            result: result.clone(),
            ..Default::default()
        },
        json!({
            "code": "BLUEPRINT_HOST_WRITE_SKIPPED", "message": "skipped",
            "failed_phase": "hosts", "partial_commit": false, "retryable": true,
            "unprivileged_skips": ["/etc/sonarr/config.xml"], "warnings": [],
            "result": result_json,
        }),
    );
    same_wire(
        BlueprintSyncReceipt {
            message: text("Blueprint synchronized successfully"),
            result,
        },
        json!({"message": "Blueprint synchronized successfully", "result": result_json}),
    );
}

#[test]
fn plugins_keep_their_wire_format() {
    let plugin = PluginRuntimeView {
        id: text("speed-test"),
        name: text("Speed test"),
        granted_scopes: vec![PluginScopeRule {
            method: text("GET"),
            route: text("/api/v1/auth/services"),
        }],
        allocated_port: Some(17001),
        last_error: Some(String::new()),
        ..Default::default()
    };
    let mut before = json!({
        "id": "speed-test", "name": "Speed test", "version": "", "sdk": "",
        "contract_version": "", "runtime_status": "", "description": "", "author": "",
        "permissions": [], "granted_scopes": [{"method": "GET", "route": "/api/v1/auth/services"}],
        "enabled": false, "status": "", "healthy": false, "allocated_port": 17001,
        "health_path": "", "ui_url": "", "proxy_base_url": "", "slot": "", "capabilities": [],
        "last_health_at": null, "last_error": "",
    });
    same_wire(plugin.clone(), before.clone());
    // Other users do not get the two administrator fields, not even as null.
    let fields = before.as_object_mut().unwrap();
    fields.remove("allocated_port");
    fields.remove("last_error");
    same_wire(
        PluginCatalog {
            plugins: vec![PluginRuntimeView {
                allocated_port: None,
                last_error: None,
                ..plugin
            }],
            rejected: vec![PluginRejection {
                id: text("broken"),
                error: text("No manifest"),
            }],
        },
        json!({
            "plugins": [before], "rejected": [{"id": "broken", "error": "No manifest"}],
        }),
    );
    let plugin = PluginRuntimeView::default();
    same_wire(
        PluginControlReceipt {
            message: text("done"),
            plugin: plugin.clone(),
        },
        json!({"message": "done", "plugin": to_value(plugin).unwrap()}),
    );
}

#[test]
fn log_sources_and_bookmarks_keep_their_wire_format() {
    same_wire(
        LogSources {
            sources: vec![text("journald"), text("syslog")],
        },
        json!({"sources": ["journald", "syslog"]}),
    );
    same_wire(
        LogBookmarks {
            bookmarks: vec![LogBookmark {
                id: 3,
                log_source: text("syslog"),
                log_line: text("line"),
                timestamp: text("2026-12-01"),
                note: String::new(),
                created_at: text("2026-12-02"),
            }],
        },
        json!({"bookmarks": [{
            "id": 3, "log_source": "syslog", "log_line": "line", "timestamp": "2026-12-01",
            "note": "", "created_at": "2026-12-02",
        }]}),
    );
}

#[test]
fn bandwidth_bodies_keep_their_wire_format() {
    same_wire(
        BandwidthRecommendation {
            recommended_upload_kbps: 4096,
            recommended_download_kbps: 8192,
            reasoning: text("why"),
            confidence: 0.85,
            swarm_health: text("healthy"),
            suggestions: vec![text("tip")],
        },
        json!({
            "recommended_upload_kbps": 4096, "recommended_download_kbps": 8192,
            "reasoning": "why", "confidence": 0.85, "swarm_health": "healthy",
            "suggestions": ["tip"],
        }),
    );
    same_wire(
        BandwidthReceipt {
            message: text("Limits applied successfully to deluge via RPC"),
            client: text("deluge"),
            applied_client: text("deluge"),
            upload_kbps: 1,
            download_kbps: 2,
            upload_limit_kbps: 1,
            download_limit_kbps: 2,
            rpc_response: text("{}"),
        },
        json!({
            "message": "Limits applied successfully to deluge via RPC",
            "client": "deluge", "applied_client": "deluge", "upload_kbps": 1,
            "download_kbps": 2, "upload_limit_kbps": 1, "download_limit_kbps": 2,
            "rpc_response": "{}",
        }),
    );
    same_wire(
        BandwidthFailure {
            code: text("BAD_GATEWAY"),
            message: text("unknown"),
            outcome_unknown: true,
            partial_apply: false,
            rollback_verified: None,
        },
        json!({
            "code": "BAD_GATEWAY", "message": "unknown", "outcome_unknown": true,
            "partial_apply": false, "rollback_verified": null,
        }),
    );
    // The dashboard sends no client, so the server picks the running one.
    assert_eq!(
        to_value(BandwidthLimits {
            upload_kbps: 1,
            download_kbps: 2,
            client: None,
        })
        .unwrap(),
        json!({"upload_kbps": 1, "download_kbps": 2})
    );
}

#[test]
fn only_an_explicit_zero_means_an_unlimited_bandwidth() {
    let read = from_value::<BandwidthLimits>;
    assert_eq!(
        read(json!({"upload_kbps": 0, "download_kbps": 2})).unwrap(),
        BandwidthLimits {
            upload_kbps: 0,
            download_kbps: 2,
            client: None,
        }
    );
    for refused in [
        json!({}),
        json!({"upload_kbps": 1}),
        json!({"download_kbps": 2}),
        json!({"upload_kbps": null, "download_kbps": 2}),
        json!({"upload_kbps": "1", "download_kbps": 2}),
        json!({"upload_kbps": 1, "download_kbps": 2.5}),
    ] {
        assert!(read(refused.clone()).is_err(), "{refused}");
    }
}
