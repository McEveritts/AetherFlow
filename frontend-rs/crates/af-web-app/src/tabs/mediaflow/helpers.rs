use super::*;

pub(super) const DEFAULT_SCAN_DIRECTORY: &str = "/mnt";

pub(super) fn is_terminal_mediaflow_event(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "complete"
            | "completed"
            | "failed"
            | "error"
            | "success"
            | "done"
            | "cancelled"
            | "needs_rescan"
    )
}

pub(super) fn queue_status_tone(status: &str) -> &'static str {
    match status {
        // Green means the work is running or done, amber means a person has to
        // act, rose means it broke; everything else is a plain fact.
        "COMPLETED" | "PROCESSING" => "success",
        "FAILED" => "danger",
        "STALLED" => "warning",
        "PENDING_APPROVAL" | "NEEDS_RESCAN" => "warning",
        "APPROVED" | "CANCELLED" => "muted",
        _ => "",
    }
}

pub(super) fn source_fingerprint(value: &Value) -> Option<String> {
    value["sourceFingerprint"]
        .as_str()
        .or_else(|| value["source_fingerprint"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(super) fn short_source_fingerprint(value: &Value) -> Option<String> {
    let raw = source_fingerprint(value)?;
    let trimmed = raw.strip_prefix("v1:").unwrap_or(&raw);
    if let Some(hex_part) = trimmed.strip_prefix("sha256:") {
        let short: String = hex_part.chars().take(12).collect();
        return Some(format!("sha256:{short}"));
    }
    Some(trimmed.chars().take(16).collect())
}

pub(super) fn approve_payload_for_row(row: &Value) -> Option<Value> {
    source_fingerprint(row).map(|fp| json!({ "sourceFingerprint": fp }))
}

pub(super) fn decision_endpoint_and_payload(
    id: i64,
    verb: &str,
    row: &Value,
) -> (String, Option<Value>) {
    if verb == "approve" {
        (
            format!("/api/v1/admin/mediaflow/approve/{id}"),
            approve_payload_for_row(row),
        )
    } else {
        (format!("/api/v1/admin/mediaflow/decline/{id}"), None)
    }
}

pub(super) fn format_live_transcode_metrics(locale: &str, item: &MediaFlowLiveProgress) -> String {
    af_web_core::i18n::translate_with(
        locale,
        "Frame {frame} · {fps} fps · {speed} · {time} · {size}",
        &[
            ("frame", &item.frame),
            ("fps", &item.fps),
            ("speed", &item.speed),
            ("time", &item.time),
            ("size", &item.size),
        ],
    )
}

pub(super) const STAGES: [(&str, &[&str]); 5] = [
    ("1 · Request", &["jellyseerr", "overseerr", "ombi", "seer"]),
    ("2 · Indexer", &["prowlarr", "jackett"]),
    (
        "3 · Downloader",
        &["qbittorrent", "sabnzbd", "nzbget", "transmission", "deluge"],
    ),
    (
        "4 · Automation / Import",
        &["sonarr", "radarr", "lidarr", "bazarr"],
    ),
    ("5 · Media Server", &["jellyfin", "plex", "emby"]),
];
#[derive(Clone, PartialEq)]
pub(super) struct StageService {
    pub service: Value,
    pub has_blueprint: bool,
    pub wired: Option<bool>,
    pub has_key: bool,
    pub running: bool,
    pub issue: Option<String>,
}

impl StageService {
    pub fn new(service: &Value, blueprints: &Value) -> Self {
        let contract = crate::tabs::contracts::decode::<
            crate::tabs::contracts::MediaFlowServiceContract,
        >(service);
        let blueprint = blueprints["blueprints"].as_array().and_then(|all| {
            all.iter().find(|entry| {
                let spec = entry.get("blueprint").unwrap_or(entry);
                spec["app_name"] == contract.id || spec["appName"] == contract.id
            })
        });
        let wired = contract
            .wired
            .or(contract.auto_configured)
            .or_else(|| blueprint.and_then(|b| b["config_applied"].as_bool()));
        let status = contract.status.to_ascii_lowercase();
        let running = matches!(status.as_str(), "running" | "active");
        let health = service["health"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let issue = if matches!(status.as_str(), "stalled" | "stalleddl") || health == "stalled" {
            Some("Stalled")
        } else if matches!(status.as_str(), "stopped" | "inactive") {
            Some("Stopped")
        } else if matches!(status.as_str(), "failed" | "install_failed") || health == "failed" {
            Some("Failed")
        } else if matches!(health.as_str(), "degraded" | "unhealthy") {
            Some("Degraded")
        } else if af_web_core::topology::is_service_exception(service)
            || service["needs_attention"] == true
        {
            Some("Needs attention")
        } else if !running && !status.is_empty() && status != "installed" {
            Some(contract.status.as_str())
        } else if wired == Some(false) {
            Some("API wiring requires configuration")
        } else {
            None
        };
        Self {
            service: service.clone(),
            has_blueprint: blueprint.is_some(),
            has_key: contract
                .api_key
                .as_deref()
                .is_some_and(|key| !key.is_empty()),
            wired,
            running,
            issue: issue.map(str::to_owned),
        }
    }
}

pub(super) fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}
pub(super) fn services(value: &Value) -> Vec<Value> {
    if let Some(entries) = value.as_object() {
        if value["services"].is_array() {
            return json_rows(value);
        }
        return entries
            .iter()
            .filter(|(_, v)| v.is_object())
            .map(|(name, v)| {
                let mut v = v.clone();
                if !v["id"].is_string() {
                    v["id"] = json!(name.to_ascii_lowercase());
                }
                if !v["name"].is_string() {
                    v["name"] = json!(name);
                }
                v
            })
            .collect();
    }
    json_rows(value)
}
pub(super) fn installed(service: &Value) -> bool {
    let service =
        crate::tabs::contracts::decode::<crate::tabs::contracts::MediaFlowServiceContract>(service);
    service.installed.unwrap_or({
        !matches!(
            service.status.as_str(),
            "" | "not_installed" | "not-installed" | "uninstalled" | "available"
        )
    })
}
pub(super) const DOWNLOAD_CLIENT_IDS: &[&str] = &[
    "qbittorrent",
    "sabnzbd",
    "nzbget",
    "transmission",
    "deluge",
    "rtorrent",
];

pub(super) const AUTOMATION_APP_IDS: &[&str] = &[
    "sonarr",
    "radarr",
    "lidarr",
    "prowlarr",
    "bazarr",
    "overseerr",
    "jellyseerr",
];

pub(super) fn pipeline_service_counts(rows: &[Value], ids: &[&str]) -> (usize, usize) {
    let mut active = 0usize;
    let mut installed_count = 0usize;
    for service in rows {
        let id = text(service, "id").to_ascii_lowercase();
        if !ids.contains(&id.as_str()) || !installed(service) {
            continue;
        }
        installed_count += 1;
        let contract = crate::tabs::contracts::decode::<
            crate::tabs::contracts::MediaFlowServiceContract,
        >(service);
        if matches!(
            contract.status.to_ascii_lowercase().as_str(),
            "running" | "active"
        ) {
            active += 1;
        }
    }
    (active, installed_count)
}

pub(super) fn safe_launch_url_for_server(
    service: &Value,
    settings: &Value,
    is_remote: bool,
) -> Option<String> {
    crate::tabs::services::mediaflow_launch_url_for_server(service, settings, is_remote)
}

#[cfg(test)]
pub(super) fn safe_launch_url(service: &Value) -> Option<String> {
    safe_launch_url_for_server(service, &Value::Null, false)
}
pub(super) fn bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 B".into();
    }
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let i = ((bytes.ln() / 1024f64.ln()).floor() as usize).min(units.len() - 1);
    format!("{:.1} {}", bytes / 1024f64.powi(i as i32), units[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_launch_url_takes_precedence_over_domain_fallbacks() {
        assert_eq!(
            safe_launch_url(&json!({
                "launch_scope": "unavailable",
                "internal_domain": "sonarr.aether.local"
            })),
            None
        );
        assert_eq!(
            safe_launch_url(&json!({
                "launch_url": "https://sonarr.example.com/sonarr",
                "public_domain": "ignored.example.com",
                "local_domain": "sonarr.aether.local"
            })),
            Some("https://sonarr.example.com/sonarr".into())
        );
        assert_eq!(
            safe_launch_url(&json!({
                "launchUrl": "http://localhost:8989/sonarr",
                "public_domain": "ignored.example.com"
            })),
            Some("http://localhost:8989/sonarr".into())
        );
        assert_eq!(
            safe_launch_url(&json!({
                "launch_url": null,
                "public_domain": "sonarr.example.com",
                "external_access_enabled": true,
                "tls_enabled": true,
                "web_path": "sonarr"
            })),
            Some("https://sonarr.example.com/sonarr".into())
        );
        assert_eq!(
            safe_launch_url(&json!({
                "public_domain": "sonarr.example.com",
                "external_access_enabled": false,
                "local_domain": "sonarr.aether.local",
                "web_path": "/sonarr"
            })),
            Some("http://sonarr.aether.local/sonarr".into())
        );
        assert_eq!(
            safe_launch_url(&json!({
                "launch_url": "javascript:alert(1)",
                "public_domain": "sonarr.example.com"
            })),
            None
        );
    }

    #[test]
    fn remote_mediaflow_launch_urls_require_validated_non_local_targets() {
        let remote_settings = json!({"baseDomain": "peer-b.example.com"});

        // Valid remote public launch_url and public_domain succeed.
        assert_eq!(
            safe_launch_url_for_server(
                &json!({
                    "id": "sonarr",
                    "launch_scope": "public",
                    "launch_url": "https://sonarr.peer-b.example.com/sonarr"
                }),
                &json!({}),
                true
            )
            .as_deref(),
            Some("https://sonarr.peer-b.example.com/sonarr")
        );
        assert_eq!(
            safe_launch_url_for_server(
                &json!({
                    "id": "radarr",
                    "public_domain": "radarr.peer-b.example.com",
                    "external_access_enabled": true,
                    "tls_enabled": true,
                    "web_path": "/radarr"
                }),
                &json!({}),
                true
            )
            .as_deref(),
            Some("https://radarr.peer-b.example.com/radarr")
        );
        assert_eq!(
            safe_launch_url_for_server(
                &json!({
                    "id": "jellyfin",
                    "external_access_enabled": true,
                    "web_path": "/web"
                }),
                &remote_settings,
                true
            )
            .as_deref(),
            Some("https://jellyfin.peer-b.example.com/web")
        );

        // Relative paths, loopback/localhost, .aether.local, local_domain, and local scopes are blocked remotely.
        for blocked in [
            json!({"id": "sonarr", "launch_url": "/sonarr"}),
            json!({"id": "sonarr", "launch_url": "http://localhost:8989/sonarr"}),
            json!({"id": "sonarr", "launch_url": "http://127.0.0.1:8989/sonarr"}),
            json!({"id": "sonarr", "launch_url": "http://[::1]:8989/sonarr"}),
            json!({"id": "sonarr", "launch_url": "http://sonarr.aether.local/sonarr"}),
            json!({"id": "sonarr", "launch_scope": "local", "launch_url": "https://sonarr.peer-b.example.com"}),
            json!({"id": "sonarr", "launch_scope": "network", "launch_url": "http://192.168.1.20:8989"}),
            json!({"id": "sonarr", "launch_scope": "internal", "launch_url": "http://sonarr.aether.local"}),
            json!({"id": "sonarr", "launch_scope": "public", "launch_url": "http://192.168.1.20:8989"}),
            json!({"id": "sonarr", "launch_scope": "public", "launch_url": "https://sonarr.lan/sonarr"}),
            json!({"id": "sonarr", "launch_scope": "public", "launch_url": "https://nas-box/sonarr"}),
            json!({"id": "sonarr", "web_ui_url": "/sonarr"}),
            json!({"id": "sonarr", "web_ui_url": "http://10.0.0.15:8989"}),
            json!({"id": "sonarr", "local_domain": "sonarr.aether.local", "external_access_enabled": false}),
            json!({"id": "sonarr", "internal_domain": "sonarr.aether.local", "external_access_enabled": false}),
            json!({"id": "sonarr", "public_domain": "sonarr.aether.local", "external_access_enabled": true}),
            json!({"id": "sonarr", "public_domain": "10.0.0.15", "external_access_enabled": true}),
            json!({"id": "sonarr", "bind_scope": "loopback", "external_access_enabled": true}),
        ] {
            assert_eq!(
                safe_launch_url_for_server(&blocked, &remote_settings, true),
                None,
                "remote launch must reject local fallback: {blocked}"
            );
        }
    }

    #[test]
    fn pipeline_exceptions_prefer_reported_failures_and_respect_confirmed_wiring() {
        let blueprint =
            json!({"blueprints":[{"blueprint":{"app_name":"qbittorrent"},"config_applied":false}]});
        let reported = |row| StageService::new(&row, &blueprint).issue;
        assert_eq!(
            reported(json!({"id":"qbittorrent","status":"running","wired":true})),
            None
        );
        assert_eq!(
            reported(json!({"id":"qbittorrent","status":"running"})).as_deref(),
            Some("API wiring requires configuration")
        );
        assert_eq!(
            reported(json!({"id":"qbittorrent","status":"stalledDL"})).as_deref(),
            Some("Stalled")
        );
        assert_eq!(
            reported(json!({"id":"qbittorrent","status":"running","health":"STALLED"})).as_deref(),
            Some("Stalled")
        );
        assert_eq!(reported(json!({"id":"sonarr","status":"installed"})), None);
    }

    #[test]
    fn pipeline_service_counts_tracks_installed_and_active_services() {
        let rows = vec![
            json!({"id": "qBittorrent", "status": "running", "installed": true}),
            json!({"id": "sabnzbd", "status": "stopped", "installed": true}),
            json!({"id": "deluge", "status": "available", "installed": false}),
            json!({"id": "sonarr", "status": "active"}),
            json!({"id": "radarr", "status": "running"}),
            json!({"id": "bazarr", "status": "not_installed"}),
        ];
        assert_eq!(pipeline_service_counts(&rows, DOWNLOAD_CLIENT_IDS), (1, 2));
        assert_eq!(pipeline_service_counts(&rows, AUTOMATION_APP_IDS), (2, 2));
    }
}
