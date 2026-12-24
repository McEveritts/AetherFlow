use super::tickets::WsAuthorizationSnapshot;
use af_models::api_notifications::PendingActionsTotal;
use af_models::api_services::{ServiceInventory, ServicesUpdate, TelemetryUpdate};
use af_models::crash::Mutex;
use af_models::live_events::LiveEvent;
use af_models::SystemMetrics;
use once_cell::sync::Lazy;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, watch, Notify};
use tokio::time::MissedTickBehavior;

const METRICS_INTERVAL: Duration = Duration::from_secs(1);
const SERVICES_INTERVAL: Duration = Duration::from_secs(15);
/// `uptime` grows all the time. A list in which nothing else is new waits this long.
const UPTIME_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct ServiceCache {
    /// Replaced only by a list worth sending, so the same `Arc` means nothing is new.
    pub(super) value: Option<Arc<ServiceInventory>>,
    pub(super) replaced_at: Option<Instant>,
    pub(super) in_flight: bool,
    pub(super) last_finished: Option<Instant>,
}

impl ServiceCache {
    pub(super) fn store(&mut self, services: ServiceInventory, now: Instant) {
        let uptime_due = self
            .replaced_at
            .is_none_or(|replaced| now.duration_since(replaced) >= UPTIME_INTERVAL);
        let nothing_new = self.value.as_deref().is_some_and(|known| {
            *known == services || (!uptime_due && equal_except_uptime(known, &services))
        });
        if !nothing_new {
            self.value = Some(Arc::new(services));
            self.replaced_at = Some(now);
        }
    }
}

fn equal_except_uptime(known: &ServiceInventory, services: &ServiceInventory) -> bool {
    known.len() == services.len()
        && known
            .iter()
            .zip(services)
            .all(|((known_name, known), (name, service))| {
                let mut known = known.clone();
                known.uptime.clone_from(&service.uptime);
                known_name == name && known == *service
            })
}

/// How much of the services list a client may see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServicesView {
    Nothing,
    Public,
    Full,
}

impl From<&WsAuthorizationSnapshot> for ServicesView {
    fn from(authorization: &WsAuthorizationSnapshot) -> Self {
        match &authorization.peer_access {
            Some(access) if !access.services.allows_read() => Self::Nothing,
            Some(access) if !access.marketplace.allows_read() => Self::Public,
            None if !authorization.diagnostics_allowed => Self::Public,
            _ => Self::Full,
        }
    }
}

/// What one client was last told about the services. It is updated when a frame is
/// made for that client and not when one is broadcast, so a client that falls behind
/// or gains access still gets the list.
#[derive(Default)]
pub(super) struct SentServices(Option<(ServicesView, Option<Arc<ServiceInventory>>)>);

/// What every connected client is told.
#[derive(Clone, Debug)]
pub(super) enum Broadcast {
    /// Each client gets its own frame for this. See [`Telemetry::metrics_frame`].
    Metrics(Arc<SystemMetrics>),
    /// Any other [`LiveEvent`], before redaction. See [`Telemetry::broadcast_event`].
    Event(String),
}

pub(super) struct Telemetry {
    pub(super) broadcast: broadcast::Sender<Broadcast>,
    pub(super) metrics: watch::Sender<Option<Arc<SystemMetrics>>>,
    pub(super) services: Mutex<ServiceCache>,
    pub(super) service_refresh: Notify,
}

impl Telemetry {
    pub(super) fn new() -> Self {
        let (broadcast, _) = broadcast::channel(256);
        let (metrics, _) = watch::channel(None);
        Self {
            broadcast,
            metrics,
            services: Mutex::new(ServiceCache::default()),
            service_refresh: Notify::new(),
        }
    }

    /// The next frame for one client, before redaction. It has the services only when
    /// this client does not know them yet.
    pub(super) fn metrics_frame(
        &self,
        metrics: &SystemMetrics,
        view: ServicesView,
        sent: &mut SentServices,
    ) -> Option<String> {
        let known = self
            .services
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .value
            .clone();
        let next = (view, known.filter(|_| view != ServicesView::Nothing));
        let unchanged = sent.0.as_ref().is_some_and(|(sent_view, sent_list)| {
            *sent_view == view
                && sent_list.as_ref().map(Arc::as_ptr) == next.1.as_ref().map(Arc::as_ptr)
        });
        let services = match &next {
            _ if unchanged => ServicesUpdate::Unchanged,
            (ServicesView::Nothing, _) => ServicesUpdate::NotAllowed,
            (_, None) => ServicesUpdate::Unchanged,
            (_, Some(services)) => ServicesUpdate::List(services.as_ref()),
        };
        let frame = serde_json::to_string(&LiveEvent::Metrics {
            data: Box::new(TelemetryUpdate {
                system: metrics,
                services,
            }),
        })
        .inspect_err(|error| tracing::warn!(%error, "WebSocket metrics frame failed to encode"))
        .ok()?;
        sent.0 = Some(next);
        Some(frame)
    }

    pub(super) fn broadcast_event(&self, event: &LiveEvent) {
        match serde_json::to_string(event) {
            Ok(text) => {
                let _ = self.broadcast.send(Broadcast::Event(text));
            }
            Err(error) => tracing::warn!(%error, "WebSocket frame failed to encode"),
        }
    }

    pub(super) fn needs_metrics(&self) -> bool {
        self.broadcast.receiver_count() > 0 || self.metrics.borrow().is_none()
    }

    /// Without a reading there is no frame. Viewers keep the values they have.
    pub(super) async fn collect_metrics<F>(&self, collector: F)
    where
        F: FnOnce() -> Option<SystemMetrics> + Send + 'static,
    {
        match tokio::task::spawn_blocking(collector).await {
            Ok(None) => {}
            Ok(Some(metrics)) => {
                let metrics = Arc::new(metrics);
                self.metrics.send_replace(Some(Arc::clone(&metrics)));
                let _ = self.broadcast.send(Broadcast::Metrics(metrics));
            }
            Err(error) => tracing::warn!(%error, "WebSocket metrics collection failed"),
        }
    }

    pub(super) async fn metrics_loop<F>(self: Arc<Self>, collector: F)
    where
        F: Fn() -> Option<SystemMetrics> + Clone + Send + 'static,
    {
        let mut tick = tokio::time::interval(METRICS_INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if self.needs_metrics() {
                self.collect_metrics(collector.clone()).await;
            }
        }
    }

    pub(super) fn try_start_service_refresh<F>(
        self: &Arc<Self>,
        collector: F,
    ) -> Option<oneshot::Receiver<()>>
    where
        F: FnOnce() -> anyhow::Result<ServiceInventory> + Send + 'static,
    {
        {
            let mut services = self
                .services
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if services.in_flight
                || services
                    .last_finished
                    .is_some_and(|finished| finished.elapsed() < SERVICES_INTERVAL)
            {
                return None;
            }
            services.in_flight = true;
        }

        let telemetry = Arc::clone(self);
        let (finished_sender, finished_receiver) = oneshot::channel();
        match std::thread::Builder::new()
            .name("ws-services".to_string())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(collector));
                let failed = !matches!(&result, Ok(Ok(_)));
                {
                    let mut services = telemetry
                        .services
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    services.in_flight = false;
                    services.last_finished = Some(Instant::now());
                    if let Ok(Ok(value)) = result {
                        services.store(value, Instant::now());
                    }
                }
                if failed {
                    tracing::warn!("WebSocket service collection failed");
                }
                let _ = finished_sender.send(());
            }) {
            Ok(_) => Some(finished_receiver),
            Err(error) => {
                {
                    let mut services = self
                        .services
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    services.in_flight = false;
                    services.last_finished = Some(Instant::now());
                }
                tracing::warn!(%error, "Could not start WebSocket service collector");
                None
            }
        }
    }

    pub(super) async fn services_loop<F>(self: Arc<Self>, collector: F)
    where
        F: Fn() -> anyhow::Result<ServiceInventory> + Clone + Send + 'static,
    {
        let mut tick = tokio::time::interval(SERVICES_INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = self.service_refresh.notified() => {}
            }
            if self.broadcast.receiver_count() == 0 {
                continue;
            }
            if let Some(refresh) = self.try_start_service_refresh(collector.clone()) {
                let _ = refresh.await;
                tick.reset();
            }
        }
    }

    pub(super) fn cached_metrics(&self) -> Option<Arc<SystemMetrics>> {
        self.metrics.borrow().clone()
    }

    pub(super) fn subscribe_metrics(&self) -> watch::Receiver<Option<Arc<SystemMetrics>>> {
        self.metrics.subscribe()
    }
}

pub(super) static TELEMETRY: Lazy<Arc<Telemetry>> = Lazy::new(|| Arc::new(Telemetry::new()));

/// Sends one event to every connected dashboard. `websocket_message_for_session` and
/// `websocket_message_for_peer_session` decide who receives it, and how much of it.
pub fn broadcast_live_event(event: &LiveEvent) {
    TELEMETRY.broadcast_event(event);
}

/// Tells open dashboards how many actions wait for approval.
pub fn broadcast_pending_actions(total: i64) {
    broadcast_live_event(&LiveEvent::PendingActions {
        data: PendingActionsTotal {
            total: total as u64,
        },
    });
}

pub(crate) fn package_diagnostics_allowed(user: &crate::auth::AuthUser) -> bool {
    user.role == "admin" && user.plugin_id.is_none() && user.plugin_scopes.is_empty()
}

/// Shared HTTP/WebSocket projection for ordinary and plugin status viewers.
/// New internal fields are private until explicitly added to this allowlist.
pub(crate) fn sanitize_services_for_viewer(services: &mut serde_json::Value) {
    let Some(services) = services.as_object_mut() else {
        return;
    };
    for service in services.values_mut() {
        let Some(service) = service.as_object_mut() else {
            continue;
        };
        service.retain(|field, _| {
            matches!(
                field.as_str(),
                "id" | "status"
                    | "uptime"
                    | "version"
                    | "managed_by"
                    | "process"
                    | "default_port"
                    | "active_port"
                    | "internal_domain"
                    | "public_domain"
                    | "external_access_enabled"
                    | "tls_enabled"
                    | "web_path"
                    | "web_scheme"
                    | "bind_scope"
                    | "launch_url"
                    | "launch_scope"
                    | "control_scope"
                    | "components"
                    | "units"
                    | "installed_version"
                    | "latest_version"
                    | "update_available"
                    | "update_checked_at"
                    | "update_url"
                    | "update_error"
                    | "job_status"
                    | "job_id"
                    | "progress"
                    | "log_line"
                    | "started_at"
                    | "last_job"
            )
        });
        if let Some(error) = service.get_mut("update_error") {
            *error = af_services::workers::public_update_error(error.as_str().unwrap_or("")).into();
        }
        let summary = af_services::package_job_progress_summary(
            service
                .get("job_status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
        );
        if service
            .get("log_line")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|line| !line.is_empty())
        {
            service.insert("log_line".into(), summary.into());
        }
        if let Some(outcome) = service
            .get_mut("last_job")
            .and_then(serde_json::Value::as_object_mut)
        {
            outcome.retain(|field, _| {
                matches!(
                    field.as_str(),
                    "job_id"
                        | "package_id"
                        | "action"
                        | "status"
                        | "started_at"
                        | "finished_at"
                        | "expected_target_version"
                        | "achieved_version"
                )
            });
        }
    }
}

pub fn sanitize_log_line(line: &str) -> String {
    af_services::redact_secrets(line)
}

pub fn sanitize_diagnostic_text_fields(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if matches!(
                    k.as_str(),
                    "sanitized_summary"
                        | "message"
                        | "error"
                        | "log_line"
                        | "line"
                        | "output"
                        | "update_error"
                        | "stderr"
                        | "stdout"
                ) {
                    if let Some(s) = v.as_str() {
                        *v = sanitize_log_line(s).into();
                    }
                }
                sanitize_diagnostic_text_fields(v);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                sanitize_diagnostic_text_fields(item);
            }
        }
        _ => {}
    }
}

/// The text of a live event that a signed-in account may read, or `None` when it may
/// not read any of it. An event without a rule here reaches nobody.
pub(super) fn websocket_message_for_session(
    message: String,
    diagnostics_allowed: bool,
) -> Option<String> {
    let mut payload: serde_json::Value = serde_json::from_str(&message).ok()?;
    match payload.get("type").and_then(serde_json::Value::as_str) {
        Some("package:progress") => {
            if diagnostics_allowed {
                sanitize_diagnostic_text_fields(&mut payload);
                return serde_json::to_string(&payload).ok();
            }
            let mut sanitized = serde_json::json!({"type": "package:progress"});
            for field in [
                "package_id",
                "job_id",
                "action",
                "status",
                "started_at",
                "finished_at",
                "expected_target_version",
                "achieved_version",
            ] {
                if let Some(value) = payload.get(field).and_then(serde_json::Value::as_str) {
                    sanitized[field] = value.into();
                }
            }
            sanitized["progress"] = payload
                .get("progress")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0)
                .clamp(0, 100)
                .into();
            sanitized["line"] = af_services::package_job_progress_summary(
                payload
                    .get("status")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(""),
            )
            .into();
            payload = sanitized;
        }
        Some("METRICS_UPDATE") => {
            if !diagnostics_allowed {
                if let Some(services) = payload
                    .get_mut("data")
                    .and_then(|data| data.get_mut("services"))
                {
                    sanitize_services_for_viewer(services);
                }
            }
        }
        // Every account may read the notifications that alert rules raise.
        Some("NOTIFICATION") => {}
        // The approval inbox is for administrators.
        Some("PENDING_ACTIONS") if diagnostics_allowed => {}
        _ => return None,
    }
    sanitize_diagnostic_text_fields(&mut payload);
    serde_json::to_string(&payload).ok()
}

/// Filters and sanitizes telemetry broadcast frames according to a verified peer grant's
/// `AccessMap` so peers without `services: read` or `marketplace: read` do not receive
/// unauthorized service inventory or package job progress frames.
pub(super) fn websocket_message_for_peer_session(
    message: String,
    access: &af_db::peers::AccessMap,
) -> Option<String> {
    if !access.has_any_access() {
        return None;
    }
    let mut payload: serde_json::Value = serde_json::from_str(&message).ok()?;
    match payload.get("type").and_then(serde_json::Value::as_str) {
        Some("package:progress") => {
            if !access.marketplace.allows_read() {
                return None;
            }
            sanitize_diagnostic_text_fields(&mut payload);
            serde_json::to_string(&payload).ok()
        }
        Some("METRICS_UPDATE") => {
            if let Some(services) = payload
                .get_mut("data")
                .and_then(|data| data.get_mut("services"))
            {
                if !access.services.allows_read() {
                    *services = serde_json::Value::Null;
                } else if !access.marketplace.allows_read() {
                    sanitize_services_for_viewer(services);
                }
            }
            sanitize_diagnostic_text_fields(&mut payload);
            serde_json::to_string(&payload).ok()
        }
        Some("NOTIFICATION") => websocket_message_for_session(message, false),
        // The same access as `GET /api/v1/admin/actions/pending`.
        Some("PENDING_ACTIONS") => {
            websocket_message_for_session(message, access.services.allows_read())
        }
        _ => None,
    }
}

/// Every list that a dashboard gets over HTTP has to come through here.
///
/// A dashboard shows that list until a live one replaces it. Without this, a service
/// that was read while it restarted would stay that way: it runs again before the next
/// regular reading, which then finds nothing new to send.
pub(crate) fn remember_services(services: &ServiceInventory) {
    TELEMETRY
        .services
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .store(services.clone(), Instant::now());
}

pub fn start_metrics_broadcast_loop() {
    af_services::spawn_supervised("live metrics", || {
        Arc::clone(&TELEMETRY).metrics_loop(af_hardware::get_system_metrics_core)
    });
    af_services::spawn_supervised("live service status", || {
        Arc::clone(&TELEMETRY)
            .services_loop(|| Ok(af_services::get_active_services()?.into_iter().collect()))
    });
}
