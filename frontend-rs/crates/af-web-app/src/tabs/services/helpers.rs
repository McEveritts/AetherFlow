//! Service rows, lifecycle rules, launch URLs, and browser helpers.
use af_web_core::{
    models::{
        api_services::{ServiceInventory, ServiceStatusItem},
        MarketplaceApp, PackageJobOutcomeRecord,
    },
    topology::{format_service_name, is_core_service, is_failing_service},
};
use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// One entry of the service inventory.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ServiceRow {
    /// The name the server lists the service under.
    pub key: String,
    /// [`Self::key`] in its usual spelling.
    pub name: String,
    /// Its `id` is never blank: a service without one is addressed by its key.
    pub service: ServiceStatusItem,
}

pub(super) fn service_rows(inventory: &ServiceInventory) -> Vec<ServiceRow> {
    let mut rows = inventory
        .iter()
        .map(|(key, service)| {
            let mut service = service.clone();
            if service.id.trim().is_empty() {
                service.id = key.clone();
            }
            ServiceRow {
                key: key.clone(),
                name: format_service_name(key),
                service,
            }
        })
        .collect::<Vec<_>>();
    rows.sort_by_cached_key(|row| row.name.to_lowercase());
    rows
}

/// The first text that is not blank.
pub(super) fn first_text<'a>(candidates: &[&'a str]) -> &'a str {
    candidates
        .iter()
        .find(|text| !text.trim().is_empty())
        .copied()
        .unwrap_or_default()
}

/// Whether the server resolved a real port. Zero means that there is none.
fn listening_port(port: i32) -> Option<i32> {
    (1..=65535).contains(&port).then_some(port)
}

pub(super) fn service_subtitle(row: &ServiceRow) -> String {
    if !row.name.eq_ignore_ascii_case(&row.key) {
        return row.key.clone();
    }
    let mut details = Vec::new();
    for value in [&row.service.managed_by, &row.service.process] {
        if !value.trim().is_empty()
            && !row.name.eq_ignore_ascii_case(value)
            && !details.contains(&value.as_str())
        {
            details.push(value.as_str());
        }
    }
    if details.is_empty() {
        "Runtime unit".into()
    } else {
        details.join(" · ")
    }
}

/// What the log viewer shows: the journal units to choose from, and the first one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LogTarget {
    pub name: String,
    pub units: Vec<String>,
    pub initial_unit: String,
}

impl LogTarget {
    /// The journal of one unit.
    pub(crate) fn unit(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            units: vec![name.clone()],
            initial_unit: name.clone(),
            name,
        }
    }

    pub(super) fn service(row: &ServiceRow) -> Self {
        let ServiceStatusItem {
            id,
            process,
            units,
            components,
            ..
        } = &row.service;
        let mut units = units
            .iter()
            .chain(components.iter().map(|component| &component.unit))
            .filter(|unit| !unit.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        let initial_unit = first_text(&[process, id]).to_string();
        if units.is_empty() {
            units.push(initial_unit.clone());
        }
        units.sort();
        units.dedup();
        Self {
            name: row.name.clone(),
            units,
            initial_unit,
        }
    }
}

fn is_core_unit(name: &str) -> bool {
    let name = name.trim_end_matches(".service");
    is_core_service(name) || name == "aetherflow-runner"
}
pub(super) fn core_service(row: &ServiceRow) -> bool {
    [&row.service.id, &row.key, &row.service.process]
        .into_iter()
        .any(|name| is_core_unit(name))
}
pub(super) fn running(row: &ServiceRow) -> bool {
    matches!(
        row.service.status.as_str(),
        "running" | "active" | "installed"
    )
}
pub(super) fn attention(row: &ServiceRow) -> bool {
    is_failing_service(&row.service) || is_failed_install(row) || row.service.status == "unhealthy"
}
pub(super) fn uptime_text(locale: &str, row: &ServiceRow) -> String {
    af_web_core::i18n::translate(locale, first_text(&[&row.service.uptime, "Unreported"]))
}
pub(super) fn group(row: &ServiceRow) -> &'static str {
    if core_service(row) {
        "core"
    } else if attention(row) {
        "attention"
    } else if running(row) {
        "running"
    } else {
        "stopped"
    }
}
pub(super) fn shared_vhost(row: &ServiceRow) -> bool {
    !core_service(row)
        && (row.service.control_scope == "shared-vhost"
            || (row.service.process == "apache2" && row.service.id != "apache2"))
}
pub(super) fn is_failed_install(row: &ServiceRow) -> bool {
    row.service
        .last_job
        .as_ref()
        .is_some_and(|job| job.action == "install" && job.status == "failed")
        || row.service.status == "install_failed"
        || row.service.job_status == "install_failed"
}
/// Why the last package job of this service needs a note, if it does.
pub(super) fn unfinished_job(row: &ServiceRow) -> Option<&PackageJobOutcomeRecord> {
    row.service
        .last_job
        .as_ref()
        .filter(|job| !job.status.trim().is_empty() && job.status != "completed")
}
pub(super) fn job_detail(job: &PackageJobOutcomeRecord) -> &str {
    first_text(&[
        job.sanitized_summary.as_deref().unwrap_or_default(),
        &job.message,
    ])
}
pub(super) fn package_operation(row: &ServiceRow) -> Option<&str> {
    [&row.service.job_status, &row.service.status]
        .into_iter()
        .map(String::as_str)
        .find(|status| {
            matches!(
                *status,
                "installing" | "updating" | "reinstalling" | "uninstalling" | "removing" | "queued"
            )
        })
}

pub(super) fn stopped(row: &ServiceRow) -> bool {
    matches!(
        row.service.status.as_str(),
        "stopped" | "inactive" | "disabled"
    )
}

pub(super) fn can_control_runtime(row: &ServiceRow, action: &str) -> bool {
    !shared_vhost(row)
        && row.service.managed_by != "embedded"
        && package_operation(row).is_none()
        && match action {
            "start" => !running(row),
            "stop" => !stopped(row),
            "restart" => true,
            _ => false,
        }
}

pub(super) fn has_available_update(row: &ServiceRow) -> bool {
    !core_service(row) && row.service.update_available && row.service.update_error.trim().is_empty()
}
pub(crate) fn safe_release_url(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")).then(|| url.to_string())
}
pub(super) fn safe_service_icon(row: &ServiceRow) -> Option<String> {
    if core_service(row) {
        return None;
    }
    let id = row.service.id.to_ascii_lowercase();
    (!id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
    .then(|| format!("/img/{id}.png"))
}
/// The default port, when the app had to move to another one.
pub(super) fn reassigned_default_port(row: &ServiceRow) -> Option<i32> {
    let active = listening_port(row.service.active_port)?;
    listening_port(row.service.default_port).filter(|default| *default != active)
}

/// What decides where an app opens. The service inventory and the app catalog both
/// report it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LaunchTarget<'a> {
    pub id: &'a str,
    pub process: &'a str,
    pub active_port: i32,
    pub default_port: i32,
    pub launch_url: Option<&'a str>,
    pub launch_scope: Option<&'a str>,
    pub web_path: &'a str,
    pub web_scheme: &'a str,
    pub bind_scope: &'a str,
    pub public_domain: &'a str,
    pub internal_domain: &'a str,
    pub external_access_enabled: bool,
    pub tls_enabled: bool,
}

impl<'a> From<&'a ServiceStatusItem> for LaunchTarget<'a> {
    fn from(service: &'a ServiceStatusItem) -> Self {
        Self {
            id: &service.id,
            process: &service.process,
            active_port: service.active_port,
            default_port: service.default_port,
            launch_url: service.launch_url.as_deref(),
            launch_scope: service.launch_scope.as_deref(),
            web_path: &service.web_path,
            web_scheme: &service.web_scheme,
            bind_scope: &service.bind_scope,
            public_domain: &service.public_domain,
            internal_domain: &service.internal_domain,
            external_access_enabled: service.external_access_enabled,
            tls_enabled: service.tls_enabled,
        }
    }
}

impl<'a> From<&'a MarketplaceApp> for LaunchTarget<'a> {
    fn from(app: &'a MarketplaceApp) -> Self {
        Self {
            id: &app.id,
            process: "",
            active_port: app.active_port,
            default_port: app.default_port,
            launch_url: app.launch_url.as_deref(),
            launch_scope: app.launch_scope.as_deref(),
            web_path: &app.web_path,
            web_scheme: &app.web_scheme,
            bind_scope: &app.bind_scope,
            public_domain: &app.public_domain,
            internal_domain: &app.internal_domain,
            external_access_enabled: app.external_access_enabled,
            tls_enabled: app.tls_enabled,
        }
    }
}

impl LaunchTarget<'_> {
    pub(super) fn web_port(&self) -> Option<i32> {
        listening_port(self.active_port).or_else(|| listening_port(self.default_port))
    }

    /// The id to configure external access for, if the app has a web page.
    pub(crate) fn external_access_id(&self) -> Option<String> {
        (!is_core_unit(self.id)
            && !is_core_unit(self.process)
            && self.web_port().is_some()
            && !self.id.trim().is_empty())
        .then(|| self.id.to_string())
    }

    /// Where the app opens, or `None` when this browser cannot reach it.
    pub(crate) fn url(&self, settings: &Value, is_remote: bool) -> Option<String> {
        let host = if is_remote {
            None
        } else {
            web_sys::window().and_then(|w| w.location().hostname().ok())
        };
        self.url_on_host(settings, host.as_deref(), is_remote)
    }

    /// Remote servers only permit validated public DNS destinations (explicit
    /// `launch_scope: "public"` or un-scoped public URLs/domains) and never emit
    /// local/internal/LAN/loopback/network scopes, non-public hosts, IP literals,
    /// single-label hosts, relative paths, or local browser hostnames.
    fn url_on_host(
        &self,
        settings: &Value,
        browser_host: Option<&str>,
        is_remote: bool,
    ) -> Option<String> {
        let scope = self.launch_scope.map(str::trim).unwrap_or_default();
        if !scope_allows_launch(scope, is_remote) {
            return None;
        }
        let resolved = self.launch_url.unwrap_or_default();
        if !resolved.trim().is_empty() || !scope.is_empty() {
            return valid_launch_url(resolved, is_remote, false).then(|| resolved.to_string());
        }

        // The server did not resolve a route, so derive one from what it reported.
        let path =
            af_models::app_metadata::validate_app_web_path(self.web_path).unwrap_or_default();
        if self.external_access_enabled && !self.public_domain.trim().is_empty() {
            if let Some(url) =
                public_domain_url(self.public_domain, self.tls_enabled, &path, is_remote)
            {
                return Some(url);
            }
            if is_remote {
                return None;
            }
        }
        if matches!(
            self.id.trim_end_matches(".service"),
            "aetherflow-api" | "aetherflow-runner"
        ) {
            return None;
        }
        let port = self.web_port()?;

        let subdomain = || {
            (self.external_access_enabled
                && self.public_domain.trim().is_empty()
                && self.bind_scope != "loopback")
                .then(|| base_domain_url(settings, self.id, &path, is_remote))
                .flatten()
        };
        if is_remote {
            return subdomain();
        }
        let internal = valid_domain(self.internal_domain)
            .then(|| format!("http://{}{path}", self.internal_domain));
        let loopback = self.bind_scope == "loopback";
        if (!self.external_access_enabled || loopback) && internal.is_some() {
            return internal;
        }
        if let Some(url) = subdomain() {
            return Some(url);
        }
        let host = browser_host?;
        if loopback && !matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1") {
            return None;
        }
        let scheme = if self.web_scheme == "https" {
            "https"
        } else {
            "http"
        };
        Some(format!("{scheme}://{host}:{port}{path}"))
    }
}

fn valid_launch_url(raw: &str, is_remote: bool, allow_relative_local: bool) -> bool {
    if !is_remote
        && allow_relative_local
        && raw.starts_with('/')
        && !raw.starts_with("//")
        && !raw.contains('\\')
    {
        return true;
    }
    url::Url::parse(raw).ok().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && (!is_remote
                || url
                    .host_str()
                    .is_some_and(crate::state::is_valid_public_remote_host))
    })
}

/// Whether the route that the server resolved can be opened from here. An empty scope
/// means that it did not resolve one.
fn scope_allows_launch(scope: &str, is_remote: bool) -> bool {
    !scope.eq_ignore_ascii_case(af_models::APP_LAUNCH_SCOPE_UNAVAILABLE)
        && (!is_remote || scope.is_empty() || scope.eq_ignore_ascii_case("public"))
}

fn public_domain_url(domain: &str, tls: bool, path: &str, is_remote: bool) -> Option<String> {
    (valid_domain(domain) && (!is_remote || crate::state::is_valid_public_remote_host(domain)))
        .then(|| format!("{}://{domain}{path}", if tls { "https" } else { "http" }))
}

/// `https://<id>.<base domain>`, when the server has a base domain.
fn base_domain_url(settings: &Value, id: &str, path: &str, is_remote: bool) -> Option<String> {
    let base = field(settings, &["baseDomain", "base_domain"])
        .trim()
        .trim_start_matches("*.")
        .to_ascii_lowercase();
    (valid_domain(&base)
        && (!is_remote || crate::state::is_valid_public_remote_host(&base))
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    .then(|| format!("https://{id}.{base}{path}"))
}

/// The first text in `value` under one of `keys`.
pub(super) fn field(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| value[*key].as_str().filter(|text| !text.trim().is_empty()))
        .unwrap_or_default()
        .to_string()
}

/// [`LaunchTarget::url`] for the MediaFlow apps. That page passes JSON, accepts more
/// field names, and never guesses a port on this host.
pub(crate) fn mediaflow_launch_url_for_server(
    info: &Value,
    settings: &Value,
    is_remote: bool,
) -> Option<String> {
    let scope = field(info, &["launch_scope"]);
    let scope = scope.trim();
    if !scope_allows_launch(scope, is_remote) {
        return None;
    }
    let resolved = field(info, &["launch_url", "launchUrl"]);
    if !resolved.is_empty() || !scope.is_empty() {
        return valid_launch_url(&resolved, is_remote, true).then_some(resolved);
    }
    let alias = field(info, &["web_ui_url", "webUiUrl", "public_url", "url"]);
    if !alias.is_empty() {
        return valid_launch_url(&alias, is_remote, true).then_some(alias);
    }
    let raw_path = field(info, &["web_path", "webPath"]);
    let path = af_models::app_metadata::validate_app_web_path(&raw_path).unwrap_or_default();
    let public = field(info, &["public_domain", "publicDomain"]);
    let external = info["external_access_enabled"] != false;
    if external && !public.is_empty() {
        if public.starts_with("http://") || public.starts_with("https://") {
            return valid_launch_url(&public, is_remote, true).then_some(public);
        }
        let tls = info["tls_enabled"] != false;
        if let Some(url) = public_domain_url(&public, tls, &path, is_remote) {
            return Some(url);
        }
        if is_remote {
            return None;
        }
    }
    if ["id", "slug", "process", "name"]
        .iter()
        .any(|key| info[*key].as_str().is_some_and(is_core_unit))
        || info["has_web_ui"] == false
        || info["default_port"].as_u64() == Some(0)
        || matches!(
            info["service_type"].as_str(),
            Some("cli" | "daemon" | "oneshot")
        )
    {
        return None;
    }
    if external && public.is_empty() && info["bind_scope"] != "loopback" {
        let id = field(info, &["id", "slug"]);
        if let Some(url) = base_domain_url(settings, &id, &path, is_remote) {
            return Some(url);
        }
    }
    if is_remote {
        return None;
    }
    let local = field(
        info,
        &[
            "local_domain",
            "localDomain",
            "internal_domain",
            "internalDomain",
        ],
    );
    if local.starts_with("http://") || local.starts_with("https://") {
        return valid_launch_url(&local, false, true).then_some(local);
    }
    valid_domain(&local).then(|| format!("http://{local}{path}"))
}
pub(super) fn valid_domain(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        && !value.starts_with('.')
        && !value.ends_with('.')
}
pub(super) async fn copy_text(value: &str) -> Result<(), String> {
    let window = web_sys::window().ok_or("Browser unavailable")?;
    let navigator = js_sys::Reflect::get(&window, &JsValue::from_str("navigator"))
        .map_err(|_| "Clipboard unavailable")?;
    let clipboard = js_sys::Reflect::get(&navigator, &JsValue::from_str("clipboard"))
        .map_err(|_| "Clipboard unavailable")?;
    let write = js_sys::Reflect::get(&clipboard, &JsValue::from_str("writeText"))
        .map_err(|_| "Clipboard unavailable")?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| "Clipboard unavailable")?;
    let promise = write
        .call1(&clipboard, &JsValue::from_str(value))
        .map_err(|_| "Clipboard access denied")?
        .dyn_into::<js_sys::Promise>()
        .map_err(|_| "Clipboard access denied")?;
    JsFuture::from(promise)
        .await
        .map_err(|_| "Clipboard access denied")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service(value: &Value) -> ServiceStatusItem {
        serde_json::from_value(value.clone()).unwrap()
    }

    fn row(value: Value) -> ServiceRow {
        let service = service(&value);
        ServiceRow {
            key: service.id.clone(),
            name: format_service_name(&service.id),
            service,
        }
    }

    fn launch_url_with_host(info: &Value, settings: &Value, host: Option<&str>) -> Option<String> {
        LaunchTarget::from(&service(info)).url_on_host(settings, host, false)
    }

    fn remote_launch_url(info: &Value, settings: &Value) -> Option<String> {
        LaunchTarget::from(&service(info)).url(settings, true)
    }

    fn external_access_target(info: &Value) -> Option<String> {
        LaunchTarget::from(&service(info)).external_access_id()
    }

    #[test]
    fn rows_are_named_after_their_key_and_sorted_by_name() {
        let inventory = ServiceInventory::from([
            ("sonarr".to_string(), ServiceStatusItem::default()),
            (
                "Apache2 Web Server".to_string(),
                ServiceStatusItem {
                    id: "apache2".into(),
                    ..Default::default()
                },
            ),
        ]);
        let rows = service_rows(&inventory);
        let ids = rows
            .iter()
            .map(|row| (row.name.as_str(), row.service.id.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [("Apache2 Web Server", "apache2"), ("Sonarr", "sonarr")]
        );
        assert!(core_service(&rows[0]) && !core_service(&rows[1]));
    }

    #[test]
    fn the_log_viewer_lists_each_unit_once() {
        let target = LogTarget::service(&row(json!({
            "id": "authentik",
            "process": "authentik-server",
            "units": ["authentik-server", "authentik-worker"],
            "components": [{"unit": "authentik-worker"}, {"unit": "redis-server"}]
        })));
        assert_eq!(
            target.units,
            ["authentik-server", "authentik-worker", "redis-server"]
        );
        assert_eq!(target.initial_unit, "authentik-server");
        assert_eq!(
            LogTarget::service(&row(json!({"id": "sonarr"}))),
            LogTarget {
                name: "Sonarr".into(),
                units: vec!["sonarr".into()],
                initial_unit: "sonarr".into()
            }
        );
    }

    #[test]
    fn a_failed_package_job_needs_attention() {
        let after = |action: &str, status: &str| {
            row(json!({
                "id": "sonarr",
                "status": "running",
                "last_job": {"action": action, "status": status, "message": "Exit 1"}
            }))
        };
        let install = after("install", "failed");
        assert!(attention(&install) && is_failed_install(&install));
        assert_eq!(unfinished_job(&install).map(job_detail), Some("Exit 1"));
        let update = after("update", "failed");
        assert!(attention(&update) && !is_failed_install(&update));
        let done = after("update", "completed");
        assert!(!attention(&done) && unfinished_job(&done).is_none());
    }

    #[test]
    fn launch_url_blocks_headless_and_loopback_subdomain_fabrication() {
        let mut resolved = json!({
            "id": "piped",
            "default_port": 8280,
            "internal_domain": "piped.aether.local",
            "external_access_enabled": false,
            "launch_scope": "unavailable"
        });
        assert_eq!(
            launch_url_with_host(&resolved, &json!({}), Some("panel.example.com")),
            None
        );
        resolved["launch_scope"] = json!("public");
        resolved["launch_url"] = json!("https://piped.example.com");
        assert_eq!(
            launch_url_with_host(&resolved, &json!({}), Some("panel.example.com")).as_deref(),
            Some("https://piped.example.com")
        );

        let disabled = json!({"id":"sonarr", "active_port":8989, "public_domain":"sonarr.example.com", "external_access_enabled":false});
        assert_eq!(
            launch_url_with_host(
                &disabled,
                &json!({"baseDomain":"example.com"}),
                Some("host.test")
            )
            .as_deref(),
            Some("http://host.test:8989")
        );
        let with_base = json!({ "baseDomain": "apps.example.com" });

        // Headless packages (default_port == 0) and core control/worker units must not render Open App
        for id in [
            "fail2ban",
            "wireguard",
            "tailscale",
            "outlinevpn",
            "aetherflow-runner",
            "aetherflow-api",
        ] {
            let service = json!({ "id": id, "default_port": 0, "status": "running" });
            assert_eq!(
                launch_url_with_host(&service, &with_base, Some("panel.example.com")),
                None,
                "{id}"
            );
        }
        assert_eq!(
            launch_url_with_host(
                &json!({ "id": "aetherflow-api", "default_port": 3001, "status": "running" }),
                &with_base,
                Some("panel.example.com"),
            ),
            None
        );

        // Loopback-only web services must not fabricate https://<id>.<baseDomain> and are blocked remotely
        let loopback = json!({
            "id": "rutorrent",
            "default_port": 8087,
            "bind_scope": "loopback",
            "external_access_enabled": false
        });
        assert_eq!(
            launch_url_with_host(&loopback, &with_base, Some("panel.example.com")),
            None
        );
        assert_eq!(
            launch_url_with_host(&loopback, &with_base, Some("127.0.0.1")),
            Some("http://127.0.0.1:8087".into())
        );

        // Explicit external access wins when configured and valid
        let exposed_loopback = json!({
            "id": "rutorrent",
            "default_port": 8087,
            "bind_scope": "loopback",
            "external_access_enabled": true,
            "public_domain": "rt.example.com",
            "tls_enabled": true
        });
        assert_eq!(
            launch_url_with_host(&exposed_loopback, &with_base, Some("panel.example.com")),
            Some("https://rt.example.com".into())
        );

        // When external access is disabled, internal_domain takes precedence over dashboard_host:port
        let disabled_with_internal = json!({
            "id": "sonarr",
            "active_port": 8989,
            "public_domain": "sonarr.example.com",
            "internal_domain": "sonarr.aether.local",
            "external_access_enabled": false
        });
        assert_eq!(
            launch_url_with_host(&disabled_with_internal, &with_base, Some("host.test")),
            Some("http://sonarr.aether.local".into())
        );

        // Loopback-bound apps with internal_domain or active external public_domain must NOT suppress Launch
        for app_id in ["palate", "mcvnc", "kasmvnc", "qbittorrent"] {
            let loopback_internal = json!({
                "id": app_id,
                "default_port": 8180,
                "bind_scope": "loopback",
                "internal_domain": format!("{app_id}.aether.local"),
                "external_access_enabled": false
            });
            assert_eq!(
                launch_url_with_host(&loopback_internal, &with_base, Some("panel.example.com")),
                Some(format!("http://{app_id}.aether.local")),
                "{app_id}"
            );
            let loopback_external = json!({
                "id": app_id,
                "default_port": 8180,
                "bind_scope": "loopback",
                "internal_domain": format!("{app_id}.aether.local"),
                "public_domain": format!("{app_id}.example.com"),
                "external_access_enabled": true
            });
            assert_eq!(
                launch_url_with_host(&loopback_external, &with_base, Some("panel.example.com")),
                Some(format!("https://{app_id}.example.com")),
                "{app_id}"
            );
        }

        // Regular network-scoped web apps can use baseDomain subdomain routing or direct host:port
        let sonarr = json!({
            "id": "sonarr",
            "default_port": 8989,
            "active_port": 8989,
            "external_access_enabled": true
        });
        assert_eq!(
            launch_url_with_host(&sonarr, &with_base, Some("panel.example.com")),
            Some("https://sonarr.apps.example.com".into())
        );
        assert_eq!(
            launch_url_with_host(&sonarr, &json!({}), Some("10.0.0.5")),
            Some("http://10.0.0.5:8989".into())
        );

        assert_eq!(
            reassigned_default_port(&row(json!({ "active_port": 18989, "default_port": 8989 }))),
            Some(8989)
        );
        assert_eq!(
            safe_service_icon(&row(json!({ "id": "Sonarr" }))),
            Some("/img/sonarr.png".into())
        );
        assert_eq!(safe_service_icon(&row(json!({ "id": "../bad" }))), None);
        assert_eq!(external_access_target(&sonarr), Some("sonarr".into()));
        assert_eq!(
            external_access_target(&json!({"id":"headless", "default_port":0})),
            None
        );
        assert_eq!(
            external_access_target(&json!({"id":"aetherflow-runner", "default_port":8080})),
            None
        );
        assert_eq!(
            external_access_target(&json!({ "id": "aetherflow-api", "default_port": 8080 })),
            None
        );

        // Retained non-root launch URLs and validated fallback web_path handling
        let retained_public = json!({
            "id": "sonarr",
            "active_port": 18989,
            "public_domain": "sonarr.example.com",
            "external_access_enabled": true,
            "tls_enabled": true,
            "web_path": "/tv/sonarr",
            "launch_scope": "public",
            "launch_url": "https://sonarr.example.com/tv/sonarr"
        });
        assert_eq!(
            launch_url_with_host(&retained_public, &json!({}), Some("panel.example.com"))
                .as_deref(),
            Some("https://sonarr.example.com/tv/sonarr")
        );
        let fallback_root = json!({
            "id": "sonarr",
            "active_port": 18989,
            "internal_domain": "sonarr.aether.local",
            "external_access_enabled": false,
            "web_path": "/"
        });
        assert_eq!(
            launch_url_with_host(&fallback_root, &json!({}), Some("panel.example.com")).as_deref(),
            Some("http://sonarr.aether.local")
        );
        let fallback_valid = json!({
            "id": "bazarr",
            "active_port": 6767,
            "internal_domain": "bazarr.aether.local",
            "external_access_enabled": false,
            "web_path": "/bazarr/"
        });
        assert_eq!(
            launch_url_with_host(&fallback_valid, &json!({}), Some("panel.example.com")).as_deref(),
            Some("http://bazarr.aether.local/bazarr")
        );
        let fallback_invalid = json!({
            "id": "bazarr",
            "active_port": 6767,
            "internal_domain": "bazarr.aether.local",
            "external_access_enabled": false,
            "web_path": "/bazarr/../admin"
        });
        assert_eq!(
            launch_url_with_host(&fallback_invalid, &json!({}), Some("panel.example.com"))
                .as_deref(),
            Some("http://bazarr.aether.local")
        );
    }

    #[test]
    fn remote_server_launch_url_never_falls_back_to_local_browser_hostname() {
        let bare_port = json!({
            "id": "sonarr",
            "default_port": 8989,
            "active_port": 8989,
            "external_access_enabled": false
        });
        assert_eq!(
            launch_url_with_host(&bare_port, &json!({}), Some("server-a.example.com")).as_deref(),
            Some("http://server-a.example.com:8989")
        );
        assert_eq!(remote_launch_url(&bare_port, &json!({})), None);

        let peer_explicit = json!({
            "id": "sonarr",
            "default_port": 8989,
            "launch_scope": "public",
            "launch_url": "https://sonarr.peer-b.example.com"
        });
        assert_eq!(
            remote_launch_url(&peer_explicit, &json!({})).as_deref(),
            Some("https://sonarr.peer-b.example.com")
        );

        let peer_public_domain = json!({
            "id": "jellyfin",
            "default_port": 8096,
            "public_domain": "jellyfin.peer-b.example.com",
            "external_access_enabled": true,
            "tls_enabled": true
        });
        assert_eq!(
            remote_launch_url(&peer_public_domain, &json!({})).as_deref(),
            Some("https://jellyfin.peer-b.example.com")
        );

        // Real-style backend DTOs: non-public scopes and non-public hosts must be suppressed remotely
        // while preserving local launch behavior.
        let remote_settings = json!({"baseDomain": "peer-b.example.com"});
        for blocked in [
            json!({"id":"sonarr","default_port":8989,"launch_scope":"internal","launch_url":"http://sonarr.aether.local"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"network","launch_url":"http://192.168.1.25:8989"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"network","launch_url":"https://sonarr.peer-b.example.com"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"local","launch_url":"https://sonarr.peer-b.example.com"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"lan","launch_url":"https://sonarr.peer-b.example.com"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"loopback","launch_url":"http://127.0.0.1:8989"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"unavailable","launch_url":"https://sonarr.peer-b.example.com"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"http://192.168.1.25:8989"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"http://10.0.0.9:8989"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"http://172.16.4.2:8989"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"http://100.64.0.9:8989"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"https://nas-box/sonarr"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"https://sonarr.lan/sonarr"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"https://sonarr.home.arpa"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"https://sonarr.aether.local"}),
            json!({"id":"sonarr","default_port":8989,"launch_scope":"public","launch_url":"http://localhost:8989"}),
            json!({"id":"sonarr","default_port":8989,"internal_domain":"sonarr.aether.local","external_access_enabled":false}),
            json!({"id":"sonarr","default_port":8989,"public_domain":"10.0.0.5","external_access_enabled":true}),
            json!({"id":"sonarr","default_port":8989,"public_domain":"sonarr.home.arpa","external_access_enabled":true}),
            json!({"id":"sonarr","default_port":8989,"public_domain":"singlelabel","external_access_enabled":true}),
        ] {
            assert_eq!(
                remote_launch_url(&blocked, &remote_settings),
                None,
                "remote services/marketplace launch must block: {blocked}"
            );
            assert_eq!(
                mediaflow_launch_url_for_server(&blocked, &remote_settings, true),
                None,
                "remote mediaflow launch must block: {blocked}"
            );
        }

        // Non-public baseDomain settings must not synthesize remote launch URLs.
        let sonarr = json!({"id": "sonarr", "default_port": 8989, "external_access_enabled": true});
        assert_eq!(
            remote_launch_url(&sonarr, &remote_settings).as_deref(),
            Some("https://sonarr.peer-b.example.com")
        );
        for bad_base in ["home.lan", "peer.aether.local", "10.0.0.1", "intranet"] {
            assert_eq!(
                remote_launch_url(&sonarr, &json!({"baseDomain": bad_base})),
                None,
                "bad remote baseDomain {bad_base}"
            );
        }

        // Local server still preserves internal/network/loopback DTO launch behavior.
        let local_internal = json!({
            "id": "sonarr",
            "default_port": 8989,
            "launch_scope": "internal",
            "launch_url": "http://sonarr.aether.local"
        });
        assert_eq!(
            launch_url_with_host(&local_internal, &json!({}), Some("panel.example.com")).as_deref(),
            Some("http://sonarr.aether.local")
        );
        let local_network = json!({
            "id": "sonarr",
            "default_port": 8989,
            "launch_scope": "network",
            "launch_url": "http://192.168.1.25:8989"
        });
        assert_eq!(
            launch_url_with_host(&local_network, &json!({}), Some("panel.example.com")).as_deref(),
            Some("http://192.168.1.25:8989")
        );
    }
}
