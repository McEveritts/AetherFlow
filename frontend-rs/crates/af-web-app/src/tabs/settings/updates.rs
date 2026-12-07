use super::*;
use crate::tabs::l10n::{fmt_or_dash, fmt_time};
use af_web_ui::{Icon, IconName};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateHeroState {
    Installing,
    Checking,
    Available,
    UpToDate,
    Unavailable,
    NotChecked,
}

fn update_hero_state(
    loading: bool,
    has_transport_error: bool,
    check_failed: bool,
    data: &Value,
) -> UpdateHeroState {
    if loading && !data.is_object() {
        return UpdateHeroState::Checking;
    }
    if has_transport_error || check_failed {
        return UpdateHeroState::Unavailable;
    }
    if data["updateAvailable"] == true {
        return UpdateHeroState::Available;
    }
    if data["updateAvailable"] == false {
        return UpdateHeroState::UpToDate;
    }
    if loading {
        UpdateHeroState::Checking
    } else {
        UpdateHeroState::NotChecked
    }
}

/// Whether the hero should say an install is under way: the job is queued or
/// running, or this view launched one and has not seen it finish. A launch whose
/// outcome stayed unverified too long is no longer claimed as installing.
fn update_installing(state: &str, launching: bool, uncertain: bool, unverified: bool) -> bool {
    !unverified && (matches!(state, "running" | "queued") || launching || uncertain)
}

/// The state word the details line shows: "idle" is the absence of an
/// operation, so it says nothing.
fn reported_state(state: &str) -> &str {
    if state == "idle" {
        ""
    } else {
        state
    }
}

/// Fills the translated "State · Phase · Receipt" line, leaving out each segment
/// whose value is empty.
fn diag_line(template: &str, values: &[(&str, String)]) -> String {
    template
        .split(" · ")
        .filter_map(|segment| {
            let Some((name, value)) = values
                .iter()
                .find(|(name, _)| segment.contains(&format!("{{{name}}}")))
            else {
                return Some(segment.to_string());
            };
            (!value.is_empty()).then(|| segment.replace(&format!("{{{name}}}"), value))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The channels the updater distinguishes, as `(value, label, description)`.
const RELEASE_CHANNELS: [(&str, &str, &str); 2] = [
    (
        "stable",
        "SettingsUpdates.stable",
        "SettingsUpdates.stableDescription",
    ),
    (
        "nightly",
        "SettingsUpdates.nightly",
        "SettingsUpdates.nightlyDescription",
    ),
];

/// The channel the server follows for a stored value. It runs every
/// non-stable value, including the older `experimental`, as nightly.
fn release_channel(stored: &str) -> &'static str {
    match stored.trim().to_ascii_lowercase().as_str() {
        "nightly" | "experimental" => "nightly",
        _ => "stable",
    }
}

fn channel_label_key(stored: &str) -> &'static str {
    if release_channel(stored) == "nightly" {
        "SettingsUpdates.nightly"
    } else {
        "SettingsUpdates.stable"
    }
}

fn update_status_auto_allowed(
    runner_available: Option<bool>,
    has_saved_job: bool,
    explicit_requests: u64,
) -> bool {
    runner_available == Some(true) || has_saved_job || explicit_requests > 0
}

#[cfg(test)]
fn runner_probe_path(is_admin: bool) -> Option<&'static str> {
    is_admin.then_some("/api/v1/admin/network/status")
}

fn runner_probe_path_for_access(is_admin: bool, can_read_network: bool) -> Option<&'static str> {
    (is_admin && can_read_network).then_some("/api/v1/admin/network/status")
}

fn update_status_auto_allowed_for_role(
    is_admin: bool,
    runner_available: Option<bool>,
    has_saved_job: bool,
    explicit_requests: u64,
) -> bool {
    !is_admin || update_status_auto_allowed(runner_available, has_saved_job, explicit_requests)
}

fn update_status_auto_allowed_for_access(
    is_admin: bool,
    is_remote: bool,
    can_read_network: bool,
    can_read_updates: bool,
    runner_available: Option<bool>,
    has_saved_job: bool,
    explicit_requests: u64,
) -> bool {
    if !can_read_updates {
        return false;
    }
    if is_remote && !can_read_network {
        return true;
    }
    update_status_auto_allowed_for_role(
        is_admin,
        runner_available,
        has_saved_job,
        explicit_requests,
    )
}

pub(super) fn update_operation_storage_key(server_id: Option<&str>) -> String {
    match server_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => format!("af-update-operation:{id}"),
        None => "af-update-operation".to_string(),
    }
}

pub(super) fn update_readiness_endpoint(is_remote: bool) -> &'static str {
    if is_remote {
        "/api/v1/auth/ready"
    } else {
        "/health/ready"
    }
}

pub(super) fn update_status(value: &Value) -> Value {
    let mut normalized = value.clone();
    if let Ok(status) = serde_json::from_value::<SelfUpdateJobStatus>(value.clone()) {
        // Current APIs also report state/operationId. Older runner-shaped
        // responses can be displayed through the same view without losing extras.
        if normalized["state"].is_null() {
            normalized["state"] = json!(match status.status.as_str() {
                "succeeded" if status.completed && status.success => "complete",
                "failed" => "failed",
                "recovery_required" => "interrupted",
                "idle" => "idle",
                _ => "running",
            });
        }
        if normalized["operationId"].is_null() && !status.job_unit.is_empty() {
            normalized["operationId"] = json!(status.job_unit);
        }
    }
    normalized
}

pub(super) async fn api_is_ready_for_server(is_remote: bool) -> bool {
    let deadline = Box::pin(gloo_timers::future::TimeoutFuture::new(8000));
    if is_remote {
        let request = Box::pin(ApiClient.get(update_readiness_endpoint(true)));
        match select(request, deadline).await {
            Either::Left((result, _)) => {
                result.is_ok_and(|value| value["status"] == "ready" && value["database"] == "ok")
            }
            Either::Right(_) => false,
        }
    } else {
        let request =
            Box::pin(ApiClient.public_request(update_readiness_endpoint(false), "GET", None));
        match select(request, deadline).await {
            Either::Left((result, _)) => {
                result.is_ok_and(|value| value["status"] == "ready" && value["database"] == "ok")
            }
            Either::Right(_) => false,
        }
    }
}
#[component]
pub(super) fn SystemUpdates(
    draft: JsonDraft,
    settings_busy: RwSignal<bool>,
    on_save: Callback<()>,
) -> impl IntoView {
    let context = app();
    let can_read_updates = Signal::derive(move || context.can_read_area(PeerArea::Updates));
    let check = use_api_when(
        can_read_updates,
        "/api/v1/auth/system/update/check".to_string(),
    );
    let job = RwSignal::new(if context.can_read_area_untracked(PeerArea::Updates) {
        storage_get(&update_operation_storage_key(
            context.active_server_id.get_untracked().as_deref(),
        ))
        .unwrap_or_default()
    } else {
        String::new()
    });
    let runner_probe_data = RwSignal::new(Value::Null);
    let runner_probe_generation = RwSignal::new(0u64);
    Effect::new(move |_| {
        let auth = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        let network_grant = context.area_revocation_epoch(PeerArea::Network);
        let path = runner_probe_path_for_access(
            context.is_admin() && can_read_updates.get(),
            context.can_read_area(PeerArea::Network),
        );
        runner_probe_generation.update(|ticket| *ticket += 1);
        let ticket = runner_probe_generation.get_untracked();
        let Some(path) = path else {
            runner_probe_data.set(Value::Null);
            return;
        };
        spawn_local(async move {
            let result = ApiClient.get(path).await;
            if runner_probe_generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Network) != network_grant
                || !context.is_admin_untracked()
                || !context.can_read_area_untracked(PeerArea::Network)
                || !context.can_read_area_untracked(PeerArea::Updates)
            {
                return;
            }
            match result {
                Ok(data) => runner_probe_data.set(data),
                Err(_) => runner_probe_data.set(Value::Null),
            }
        });
    });
    let runner_available = Signal::derive(move || {
        crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(
            &runner_probe_data.get(),
        )
        .runner_available
    });
    let status = ApiResource {
        data: RwSignal::new(Value::Null),
        loading: RwSignal::new(false),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let generation = RwSignal::new(0u64);
    Effect::new(move |_| {
        let is_admin = context.is_admin();
        let is_remote = context.is_remote();
        let can_read_network = context.can_read_area(PeerArea::Network);
        let can_read_updates_now = can_read_updates.get();
        let updates_grant = context.area_revocation_epoch(PeerArea::Updates);
        let available = runner_available.get();
        let unit = job.get();
        let requests = status.revision.get();
        let auth = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        generation.update(|ticket| *ticket += 1);
        let ticket = generation.get_untracked();
        if !can_read_updates_now {
            status.data.set(Value::Null);
            status.loading.set(false);
            status.error.set(None);
            return;
        }
        if !update_status_auto_allowed_for_access(
            is_admin,
            is_remote,
            can_read_network,
            can_read_updates_now,
            available,
            !unit.is_empty(),
            requests,
        ) {
            status.loading.set(false);
            status.error.set(None);
            return;
        }
        status.loading.set(true);
        let path = if unit.is_empty() {
            "/api/v1/auth/system/update/status".to_string()
        } else {
            format!(
                "/api/v1/auth/system/update/status?job_unit={}",
                encode(&unit)
            )
        };
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(status.loading, generation, ticket);
        spawn_local(async move {
            let result = ApiClient.get(&path).await;
            if generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Updates) != updates_grant
                || !context.is_admin_untracked()
                || !context.can_read_area_untracked(PeerArea::Updates)
            {
                return;
            }
            match result {
                Ok(data) => {
                    status.data.set(data);
                    status.error.set(None);
                }
                Err(error) => status.error.set(Some(error)),
            }
            busy_guard.release();
        });
    });
    let status_value = Signal::derive(move || update_status(&status.data.get()));
    let confirm = RwSignal::new(false);
    let launching = RwSignal::new(false);
    let uncertain = RwSignal::new(false);
    let previous = RwSignal::new(String::new());
    let launch_at = RwSignal::new(0.0);
    let last_check = RwSignal::new(0.0);
    let last_status = RwSignal::new(0.0);
    let last_retry = RwSignal::new(js_sys::Date::now());
    let clock = RwSignal::new(js_sys::Date::now());
    let ready = RwSignal::new(false);
    let ready_busy = RwSignal::new(false);
    let observed_terminal = RwSignal::new(String::new());
    let unverified =
        Signal::derive(move || uncertain.get() && clock.get() - launch_at.get() > 180_000.0);
    let tick = StoredValue::new_local(None::<gloo_timers::callback::Interval>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Updates);
        let allowed = can_read_updates.get();
        let key = update_operation_storage_key(context.active_server_id.get_untracked().as_deref());
        job.set(if allowed {
            storage_get(&key).unwrap_or_default()
        } else {
            String::new()
        });
        status.data.set(Value::Null);
        status.error.set(None);
        status.loading.set(false);
        confirm.set(false);
        launching.set(false);
        uncertain.set(false);
        previous.set(String::new());
        last_check.set(0.0);
        last_status.set(0.0);
        ready.set(false);
        ready_busy.set(false);
        observed_terminal.set(String::new());
        tick.set_value(None);
    });
    Effect::new(move |_| {
        let active = can_read_updates.get()
            && !unverified.get()
            && (launching.get()
                || uncertain.get()
                || status_value
                    .with(|value| matches!(value["state"].as_str(), Some("running" | "queued"))));
        if !active {
            tick.set_value(None);
            return;
        }
        if tick.with_value(Option::is_some) {
            return;
        }
        tick.set_value(Some(gloo_timers::callback::Interval::new(
            2_000,
            move || {
                if !context.can_read_area_untracked(PeerArea::Updates) {
                    return;
                }
                let now = js_sys::Date::now();
                clock.set(now);
                if !status.loading.get_untracked() || now - last_retry.get_untracked() > 10_000.0 {
                    last_retry.set(now);
                    status.refresh();
                }
                if !ready_busy.get_untracked() {
                    let server_epoch = context.server_epoch.get_untracked();
                    let updates_grant = context.area_revocation_epoch_untracked(PeerArea::Updates);
                    let is_remote = context.is_remote_untracked();
                    ready_busy.set(true);
                    let mut busy_guard = crate::tabs::busy::BusyGuard::new(ready_busy);
                    spawn_local(async move {
                        let result = api_is_ready_for_server(is_remote).await;
                        if ready.try_get_untracked().is_some()
                            && context.server_epoch.try_get_untracked() == Some(server_epoch)
                            && context.area_revocation_epoch_untracked(PeerArea::Updates)
                                == updates_grant
                            && context.can_read_area_untracked(PeerArea::Updates)
                        {
                            ready.set(result);
                        }
                        if ready_busy.try_get_untracked().is_some() {
                            busy_guard.release();
                        }
                    });
                }
            },
        )));
    });
    on_cleanup(move || tick.set_value(None));
    Effect::new(move |_| {
        let value = check.data.get();
        if value.is_object() && check.error.get().is_none() {
            last_check.set(js_sys::Date::now());
        }
    });
    Effect::new(move |_| {
        let value = status_value.get();
        if value.is_object() && status.error.get().is_none() {
            let storage_key =
                update_operation_storage_key(context.active_server_id.get_untracked().as_deref());
            last_status.set(js_sys::Date::now());
            last_retry.set(js_sys::Date::now());
            let operation = text(&value, "operationId");
            clock.set(js_sys::Date::now());
            if matches!(value["state"].as_str(), Some("running" | "queued")) {
                launching.set(true);
            }
            if value["state"] == "running"
                && job.get_untracked().is_empty()
                && !operation.is_empty()
            {
                job.set(operation.clone());
                storage_set(&storage_key, &operation);
            }
            if uncertain.get_untracked()
                && !operation.is_empty()
                && operation != previous.get_untracked()
            {
                job.set(operation.clone());
                storage_set(&storage_key, &operation);
                uncertain.set(false);
            }
        }
    });
    Effect::new(move |_| {
        let value = status_value.get();
        let unit = job.get();
        if !unit.is_empty()
            && (launching.get() || uncertain.get())
            && text(&value, "operationId") == unit
            && matches!(
                value["state"].as_str(),
                Some("complete" | "failed" | "interrupted")
            )
            && observed_terminal.get_untracked() != unit
            && status.error.get().is_none()
            && clock.get() - last_status.get() < 15_000.0
            && (value["state"] != "complete" || ready.get())
        {
            observed_terminal.set(unit);
            launching.set(false);
            uncertain.set(false);
            if value["state"] == "complete" {
                check.refresh();
                context.toast(
                    tt(
                        context,
                        "Update receipt confirmed and API readiness restored",
                    ),
                    false,
                );
                if !context.is_remote_untracked() {
                    context.refresh_session();
                }
            } else {
                context.toast(
                    tt(
                        context,
                        value["error"]
                            .as_str()
                            .unwrap_or("Update failed; inspect updater logs"),
                    ),
                    true,
                );
            }
        }
    });
    let can_launch = Signal::derive(move || {
        let value = status_value.get();
        let release = check.data.get();
        let now = js_sys::Date::now();
        context.is_admin()
            && context.can_write_area(crate::state::PeerArea::Updates)
            && !launching.get()
            && !uncertain.get()
            && !settings_busy.get()
            && status.error.get().is_none()
            && check.error.get().is_none()
            && now - last_status.get() < 15_000.0
            && now - last_check.get() < 90_000.0
            && matches!(
                value["state"].as_str(),
                Some("idle" | "failed" | "complete")
            )
            && release["updateAvailable"] == true
            && release["error"].as_str().unwrap_or("").is_empty()
            && !text(&release, "currentVersion").is_empty()
            && !text(&release, "latestVersion").is_empty()
            && release["currentVersion"] != release["latestVersion"]
            && draft.with(|d| {
                d.value().ok().is_some_and(|v| {
                    v["updateChannel"] == d.baseline()["updateChannel"]
                        && (release["channel"].is_null()
                            || release["channel"] == d.baseline()["updateChannel"])
                })
            })
    });
    let launch = Callback::new(move |()| {
        if !can_launch.get_untracked() {
            return;
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let updates_grant = context.area_revocation_epoch_untracked(PeerArea::Updates);
        let storage_key =
            update_operation_storage_key(context.active_server_id.get_untracked().as_deref());
        launching.set(true);
        uncertain.set(true);
        previous.set(status_value.with_untracked(|v| text(v, "operationId")));
        // An uncertain launch must observe the global journal, not a prior
        // completed receipt left over from an earlier update.
        job.set(String::new());
        storage_set(&storage_key, "");
        launch_at.set(js_sys::Date::now());
        ready.set(false);
        spawn_local(async move {
            let result = ApiClient
                .post("/api/v1/admin/system/update/run", None)
                .await;
            if launching.try_get_untracked().is_none()
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Updates) != updates_grant
                || !context.is_admin_untracked()
                || !context.can_read_area_untracked(PeerArea::Updates)
            {
                return;
            }
            match result {
                Ok(value) => {
                    let unit = text(&value, "job_unit");
                    if unit.starts_with("aetherflow-self-update-deploy-") {
                        job.set(unit.clone());
                        storage_set(&storage_key, &unit);
                        uncertain.set(false);
                        confirm.set(false);
                        context.toast(
                            tt(
                                context,
                                value["message"].as_str().unwrap_or("Update accepted"),
                            ),
                            false,
                        );
                    } else {
                        context.toast(tt(context, "Update response had no verifiable receipt. Reconnecting to determine its outcome."),true);
                    }
                }
                Err(error) => {
                    if error.status != 0 && error.status < 500 {
                        launching.set(false);
                        uncertain.set(false);
                    }
                    context.toast(tt(context, &error.message), true);
                }
            }
            status.refresh();
        });
    });
    // The check reports releases for the saved channel, so saving a different
    // one makes the shown result stale.
    let accepted_channel = Memo::new(move |_| {
        context
            .settings
            .with(|value| value["updateChannel"].as_str().map(str::to_string))
    });
    Effect::new(move |previous: Option<Option<String>>| {
        let current = accepted_channel.get();
        if matches!((&previous, &current), (Some(Some(before)), Some(now)) if before != now)
            && can_read_updates.get_untracked()
        {
            check.refresh();
        }
        current
    });
    let check_failed = Signal::derive(move || {
        check
            .data
            .with(|value| !value["error"].as_str().unwrap_or_default().is_empty())
    });
    let saved_channel = Signal::derive(move || {
        draft.with(|draft| {
            channel_label_key(
                draft.baseline()["updateChannel"]
                    .as_str()
                    .unwrap_or_default(),
            )
        })
    });
    let draft_channel = move || {
        draft_value(draft)["updateChannel"]
            .as_str()
            .map(release_channel)
            .unwrap_or("stable")
    };
    let in_progress = Signal::derive(move || {
        status_value.with(|v| {
            update_installing(
                v["state"].as_str().unwrap_or_default(),
                launching.get(),
                uncertain.get(),
                unverified.get(),
            )
        })
    });
    let hero_state = Signal::derive(move || {
        let installing = status_value.with(|v| {
            update_installing(
                v["state"].as_str().unwrap_or_default(),
                launching.get(),
                uncertain.get(),
                unverified.get(),
            )
        });
        if installing {
            return UpdateHeroState::Installing;
        }
        check.data.with(|data| {
            update_hero_state(
                check.loading.get(),
                check.error.get().is_some(),
                check_failed.get(),
                data,
            )
        })
    });
    // The saved channel is a server setting; without the grant the draft is
    // empty and must not be shown as "Stable".
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let channel_locked = move || {
        !context.is_admin()
            || !context.can_read_area(PeerArea::Settings)
            || !context.can_write_area(PeerArea::Settings)
    };
    view! {
        // Nothing to show without either grant: the pane's callout stands alone.
        <Show when=move || can_read_updates.get() || can_read_settings.get()>
        <SettingsGroup title="Settings.systemUpdates" panel=false>
            <Show
                when=move || can_read_updates.get()
                fallback=move || view! {
                    // The pane already explains a missing settings grant.
                    <Show when=move || can_read_settings.get()>
                        <SettingsCallout tone="warn" class="af-notice af-notice-warn">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Updates, false)
                                    .unwrap_or_default()
                            }}
                        </SettingsCallout>
                    </Show>
                }
            >
            <div class="af-v2-panel af-set-updates-card">
                <div class="af-set-hero">
                    <div class="af-set-hero-lead">
                        <div class="af-set-hero-title" role="status">
                            <span>
                                {move || match hero_state.get() {
                                    UpdateHeroState::Installing => {
                                        let latest = check.data.with(|v| text(v, "latestVersion"));
                                        if latest.is_empty() {
                                            tt(context, "SettingsUpdates.heroInstallingUpdate")
                                        } else {
                                            tt_with(
                                                context,
                                                "SettingsUpdates.heroInstalling",
                                                &[("version", &latest)],
                                            )
                                        }
                                    }
                                    UpdateHeroState::Available => {
                                        let latest = check.data.with(|v| text(v, "latestVersion"));
                                        if latest.is_empty() {
                                            tt(context, "Settings.updateAvailable")
                                        } else {
                                            tt_with(
                                                context,
                                                "SettingsUpdates.heroAvailable",
                                                &[("version", &latest)],
                                            )
                                        }
                                    }
                                    UpdateHeroState::UpToDate => {
                                        let current = check.data.with(|v| text(v, "currentVersion"));
                                        if current.is_empty() {
                                            tt(context, "Settings.upToDate")
                                        } else {
                                            tt_with(
                                                context,
                                                "SettingsUpdates.heroUpToDate",
                                                &[("version", &current)],
                                            )
                                        }
                                    }
                                    UpdateHeroState::Checking => {
                                        tt(context, "Settings.checkingUpdates")
                                    }
                                    UpdateHeroState::Unavailable => {
                                        tt(context, "SettingsUpdates.heroCheckFailed")
                                    }
                                    UpdateHeroState::NotChecked => {
                                        tt(context, "SettingsUpdates.notChecked")
                                    }
                                }}
                            </span>
                            // The chip names the channel, not the result, so it keeps
                            // one neutral tone in every state.
                            <Show when=move || {
                                can_read_settings.get()
                                    && hero_state.get() != UpdateHeroState::Checking
                            }>
                                <span class="af-v2-chip af-v2-chip--sm">
                                    {move || tt(context, saved_channel.get())}
                                </span>
                            </Show>
                        </div>
                        {move || {
                            // The up-to-date title already says it all.
                            let sub = match hero_state.get() {
                                UpdateHeroState::Installing | UpdateHeroState::Available => {
                                    let current = check.data.with(|v| text(v, "currentVersion"));
                                    if current.is_empty() {
                                        String::new()
                                    } else {
                                        tt_with(
                                            context,
                                            "SettingsUpdates.heroOnVersion",
                                            &[("version", &current)],
                                        )
                                    }
                                }
                                _ => String::new(),
                            };
                            (!sub.is_empty()).then(|| {
                                view! { <p class="af-set-hero-sub">{sub}</p> }
                            })
                        }}
                    </div>
                    <div class="af-actions af-set-hero-actions">
                        {move || check.data.with(|v| {
                            let url = text(v, "url");
                            url.starts_with("https://github.com/McEveritts/AetherFlow/").then(|| {
                                view! {
                                    <a
                                        class="af-btn af-v2-btn"
                                        data-variant="ghost"
                                        href=url
                                        target="_blank"
                                        rel="noopener noreferrer"
                                    >
                                        <Icon name=IconName::ExternalLink class="af-set-btn-icon" />
                                        <span>{move || tt(context, "View release on GitHub")}</span>
                                    </a>
                                }
                            })
                        })}
                        <button
                            type="button"
                            class="af-btn af-v2-btn"
                            disabled=move || {
                                check.loading.get()
                                    || !context.can_read_area(crate::state::PeerArea::Updates)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Updates, false)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if context.can_read_area_untracked(PeerArea::Updates) {
                                    check.refresh();
                                    status.refresh();
                                }
                            }
                        >
                            <Icon name=IconName::RefreshCw class="af-set-btn-icon" />
                            <span>
                                {move || {
                                    if check.loading.get() {
                                        tt(context, "Settings.checkingUpdates")
                                    } else {
                                        tt(context, "SettingsUpdates.check")
                                    }
                                }}
                            </span>
                        </button>
                        <Show when=move || check.data.with(|v| v["updateAvailable"] == true)>
                            <button
                                type="button"
                                class="af-btn-primary af-v2-btn-primary"
                                disabled=move || !can_launch.get()
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Updates, true)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| confirm.set(true)
                            >
                                <Icon name=IconName::Download class="af-set-btn-icon" />
                                <span>{move || tt(context, "SettingsUpdates.install")}</span>
                            </button>
                        </Show>
                    </div>
                    <Show when=move || in_progress.get()>
                        <SettingsCallout
                            tone="accent"
                            class="af-notice af-notice-info af-set-hero-callout"
                        >
                            {move || tt(
                                context,
                                "Update in progress. Reconnecting automatically while aetherflow-api restarts.",
                            )}
                        </SettingsCallout>
                    </Show>
                    // Every state's callout takes the same slot, under the hero's head.
                    <Show when=move || check_failed.get()>
                        <SettingsCallout tone="warn" class="af-notice af-notice-warn af-set-hero-callout">
                            <p class="whitespace-pre-wrap break-words">
                                {move || check.data.with(|v| text(v, "message"))}
                            </p>
                            {move || {
                                let retry = check.data.with(|v| text(v, "retryAt"));
                                (!retry.is_empty()).then(|| {
                                    view! {
                                        <p>
                                            {tt_with(
                                                context,
                                                "SettingsUpdates.retryAt",
                                                &[("time", &fmt_time(context, &retry))],
                                            )}
                                        </p>
                                    }
                                })
                            }}
                        </SettingsCallout>
                    </Show>
                    <Show when=move || unverified.get()>
                        <SettingsCallout tone="warn" role="alert" class="af-notice af-notice-warn af-set-hero-callout">
                            {move || tt(
                                context,
                                "The launch outcome remains unverified. Inspect updater logs before retrying.",
                            )}
                        </SettingsCallout>
                    </Show>
                    <Show when=move || {
                        status.error.get().is_none()
                            && !status_value.with(|v| text(v, "error")).is_empty()
                    }>
                        <SettingsCallout tone="bad" role="alert" class="af-notice af-notice-danger af-set-hero-callout">
                            {move || status_value.with(|v| text(v, "error"))}
                        </SettingsCallout>
                    </Show>
                    <div class="af-set-hero-callout af-set-hero-feedback">
                        <Show when=move || !check.error.get().is_some_and(|error| error.status == 503)>
                            <ResourceFeedback resource=check />
                        </Show>
                        <Show when=move || !status.error.get().is_some_and(|error| error.status == 503)>
                            <ResourceFeedback resource=status />
                        </Show>
                    </div>
                </div>
                <hr class="af-v2-divider af-set-panel-divider" />
                <dl
                    class="af-set-facts"
                    class:af-set-facts--three=move || !can_read_settings.get()
                >
                    <div>
                        <dt>{move || tt(context, "SettingsUpdates.currentVersion")}</dt>
                        <dd class="tabular-nums">
                            {move || check.data.with(|v| fmt_or_dash(&text(v, "currentVersion")))}
                            {move || {
                                let commit = check.data.with(|v| {
                                    v["currentCommit"]
                                        .as_str()
                                        .or_else(|| v["commit"].as_str())
                                        .filter(|commit| !commit.is_empty())
                                        .map(|commit| {
                                            tt_with(
                                                context,
                                                "Commit: {commit}",
                                                &[("commit", commit)],
                                            )
                                        })
                                        .unwrap_or_default()
                                });
                                (!commit.is_empty()).then(|| {
                                    view! { <small class="af-set-mono">{commit}</small> }
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "SettingsUpdates.latestOnChannel")}</dt>
                        <dd class="tabular-nums">
                            {move || {
                                if check_failed.get() {
                                    tt(context, "SettingsUpdates.unavailable")
                                } else {
                                    check.data.with(|v| fmt_or_dash(&text(v, "latestVersion")))
                                }
                            }}
                        </dd>
                    </div>
                    <Show when=move || can_read_settings.get()>
                        <div>
                            <dt>{move || tt(context, "SettingsUpdates.channel")}</dt>
                            <dd>{move || tt(context, saved_channel.get())}</dd>
                        </div>
                    </Show>
                    <div>
                        <dt>{move || tt(context, "SettingsUpdates.lastChecked")}</dt>
                        <dd class="tabular-nums">
                            {move || {
                                let checked = last_check.get();
                                if checked > 0.0 {
                                    af_web_core::format::format_timestamp_ms(
                                        checked,
                                        &crate::tabs::l10n::locale(context),
                                    )
                                } else {
                                    tt(context, "SettingsUpdates.notChecked")
                                }
                            }}
                        </dd>
                    </div>
                </dl>
                // Operation details only mean something once an update has started.
                <Show when=move || {
                    status.error.get().is_none()
                        && status_value.with(|v| {
                            !reported_state(&text(v, "state")).is_empty()
                                || !text(v, "phase").is_empty()
                                || !text(v, "operationId").is_empty()
                        })
                }>
                    <div class="af-set-updates-diag">
                        <p class="af-set-wrap">
                            {move || {
                                let template = tt(
                                    context,
                                    "State: {state} · Phase: {phase} · Receipt: {receipt}",
                                );
                                status_value.with(|v| {
                                    let word = |key: &str| {
                                        let value = text(v, key);
                                        if value.is_empty() {
                                            value
                                        } else {
                                            tt(context, &value)
                                        }
                                    };
                                    let state = text(v, "state");
                                    let state = reported_state(&state);
                                    let line = diag_line(
                                        &template,
                                        &[
                                            (
                                                "state",
                                                if state.is_empty() {
                                                    String::new()
                                                } else {
                                                    tt(context, state)
                                                },
                                            ),
                                            ("phase", word("phase")),
                                            ("receipt", text(v, "operationId")),
                                        ],
                                    );
                                    wrapped_value(&line)
                                })
                            }}
                        </p>
                    </div>
                </Show>
            </div>
            <Show when=move || {
                !check_failed.get()
                    && check.data.with(|v| !text(v, "message").trim().is_empty())
            }>
                <details class="af-disclosure af-v2-disclosure af-v2-panel af-set-notes-panel">
                    <summary class="af-set-notes-summary">
                        <Icon name=IconName::ChevronDown class="af-v2-disclosure-chevron" />
                        <span>{move || tt(context, "SettingsUpdates.releaseNotes")}</span>
                    </summary>
                    <div class="af-set-notes-body">
                        <p class="whitespace-pre-wrap break-words">
                            {move || check.data.with(|v| text(v, "message"))}
                        </p>
                    </div>
                </details>
            </Show>
            <Show when=move || {
                runner_available.get() == Some(false)
                    || check.error.get().is_some_and(|error| error.status == 503)
                    || status.error.get().is_some_and(|error| error.status == 503)
            }>
                <p role="status" class="af-set-note">
                    <Icon name=IconName::Info />
                    <span>{move || tt(context, "Runner daemon offline / idle")}</span>
                </p>
            </Show>
            <p class="af-set-note">
                <Icon name=IconName::Info />
                <span>
                    {move || tt(
                        context,
                        "Rollback is managed by the host updater; this server does not expose a rollback API.",
                    )}
                </span>
            </p>
            <ConfirmDialog
                open=confirm
                title="Apply system update?"
                message="The API and runner may restart. Keep this view open to verify the operation receipt and readiness."
                busy=launching
                on_confirm=launch
            />
            </Show>
        </SettingsGroup>
        </Show>
        <Show when=move || can_read_settings.get()>
        <SettingsGroup
            title="SettingsUpdates.releaseChannel"
            description="SettingsUpdates.saveBeforeInstall"
            panel=false
        >
            <div class="af-v2-panel af-set-list">
                <fieldset class="min-w-0 af-set-fieldset" disabled=channel_locked>
                    <legend class="sr-only">
                        {move || tt(context, "SettingsUpdates.releaseChannel")}
                    </legend>
                    <div class="af-set-choices af-set-channel-choices">
                        {RELEASE_CHANNELS
                            .into_iter()
                            .map(|(value, label, description)| {
                                let title_id = format!("update-channel-{value}-label");
                                let description_id = format!("update-channel-{value}-desc");
                                view! {
                                    <label class="af-option af-set-choice">
                                        <input
                                            type="radio"
                                            name="update-channel"
                                            value=value
                                            class="af-set-radio-input"
                                            aria-labelledby=title_id.clone()
                                            aria-describedby=description_id.clone()
                                            prop:checked=move || draft_channel() == value
                                            on:change=move |_| {
                                                edit(draft, "updateChannel", json!(value))
                                            }
                                        />
                                        <span class="af-set-radio" aria-hidden="true"></span>
                                        <span class="af-set-choice-body min-w-0">
                                            <span
                                                class="af-item-title af-set-choice-title"
                                                id=title_id
                                            >
                                                {move || tt(context, label)}
                                            </span>
                                            <span
                                                class="af-set-choice-desc"
                                                id=description_id
                                            >
                                                {move || tt(context, description)}
                                            </span>
                                        </span>
                                    </label>
                                }
                            })
                            .collect_view()}
                    </div>
                </fieldset>
                <Show when=move || context.is_admin()>
                    <DraftButtons
                        draft
                        busy=settings_busy
                        on_save
                        label="SettingsUpdates.saveChannel"
                        quiet=true
                        footer=true
                        disabled=Signal::derive(move || {
                            channel_locked() || draft.with(draft_block).is_some()
                        })
                        title=Signal::derive(move || {
                            save_title(context, draft.with(draft_block))
                        })
                    />
                </Show>
            </div>
        </SettingsGroup>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_channels_collapse_to_the_two_the_updater_runs() {
        for (stored, expected) in [
            ("stable", "stable"),
            ("", "stable"),
            ("nightly", "nightly"),
            (" Nightly ", "nightly"),
            ("experimental", "nightly"),
            ("unknown", "stable"),
        ] {
            assert_eq!(release_channel(stored), expected, "{stored:?}");
        }
    }

    #[test]
    fn update_status_only_runs_for_capability_receipts_or_explicit_checks() {
        for (available, saved, requests, expected) in [
            (None, false, 0, false),
            (Some(false), false, 0, false),
            (Some(true), false, 0, true),
            (None, true, 0, true),
            (Some(false), true, 0, true),
            (None, false, 1, true),
            (Some(false), false, 1, true),
            (Some(false), true, u64::MAX, true),
        ] {
            assert_eq!(
                update_status_auto_allowed(available, saved, requests),
                expected,
                "runner={available:?}, saved={saved}, requests={requests}"
            );
        }
    }

    #[test]
    fn non_admin_never_probes_admin_network_status_and_allows_update_status() {
        assert_eq!(
            runner_probe_path(true),
            Some("/api/v1/admin/network/status")
        );
        assert_eq!(runner_probe_path(false), None);
        assert!(update_status_auto_allowed_for_role(false, None, false, 0));
        assert!(!update_status_auto_allowed_for_role(true, None, false, 0));
        assert!(!update_status_auto_allowed_for_role(
            true,
            Some(false),
            false,
            0
        ));
        assert!(update_status_auto_allowed_for_role(
            true,
            Some(true),
            false,
            0
        ));
    }

    #[test]
    fn remote_updates_use_authenticated_ready_endpoint_and_server_scoped_storage_key() {
        assert_eq!(update_readiness_endpoint(false), "/health/ready");
        assert_eq!(update_readiness_endpoint(true), "/api/v1/auth/ready");
        assert_eq!(update_operation_storage_key(None), "af-update-operation");
        assert_eq!(
            update_operation_storage_key(Some("media-2")),
            "af-update-operation:media-2"
        );
        assert_eq!(runner_probe_path_for_access(true, false), None);
        assert!(update_status_auto_allowed_for_access(
            true, true, false, true, None, false, 0
        ));
        assert!(!update_status_auto_allowed_for_access(
            true, true, false, false, None, false, 0
        ));
    }

    #[test]
    fn installing_is_claimed_only_while_an_install_can_be_running() {
        assert!(update_installing("running", false, false, false));
        assert!(update_installing("queued", false, false, false));
        assert!(update_installing("", true, true, false));
        assert!(!update_installing("idle", false, false, false));
        assert!(!update_installing("complete", false, false, false));
        assert!(!update_installing("", true, true, true));
    }

    #[test]
    fn every_catalog_keeps_the_details_template_splittable() {
        // `diag_line` drops a segment by splitting on " · ", so each language
        // must keep one placeholder in each of three segments.
        for locale in ["en", "de", "dk", "es", "fr", "zh"] {
            let template = af_web_core::i18n::translate(
                locale,
                "State: {state} · Phase: {phase} · Receipt: {receipt}",
            );
            let segments = template.split(" · ").collect::<Vec<_>>();
            assert_eq!(segments.len(), 3, "{locale}: {template}");
            for (segment, name) in segments.iter().zip(["{state}", "{phase}", "{receipt}"]) {
                assert!(segment.contains(name), "{locale}: {template}");
                assert_eq!(segment.matches('{').count(), 1, "{locale}: {template}");
            }
        }
    }

    #[test]
    fn diag_line_leaves_out_empty_segments() {
        let template = "State: {state} · Phase: {phase} · Receipt: {receipt}";
        let line = |state: &str, phase: &str, receipt: &str| {
            diag_line(
                template,
                &[
                    ("state", state.into()),
                    ("phase", phase.into()),
                    ("receipt", receipt.into()),
                ],
            )
        };
        assert_eq!(line("complete", "", ""), "State: complete");
        // "idle" is not worth a line of its own.
        assert_eq!(line(reported_state("idle"), "", ""), "");
        assert_eq!(
            line(reported_state("idle"), "", "unit-1"),
            "Receipt: unit-1"
        );
        assert_eq!(
            line("running", "deploying", "unit-1"),
            "State: running · Phase: deploying · Receipt: unit-1"
        );
        assert_eq!(
            line("failed", "", "unit-1"),
            "State: failed · Receipt: unit-1"
        );
    }

    #[test]
    fn hero_state_reflects_check_lifecycle_and_errors() {
        assert_eq!(
            update_hero_state(true, false, false, &Value::Null),
            UpdateHeroState::Checking
        );
        assert_eq!(
            update_hero_state(false, true, false, &json!({"updateAvailable": true})),
            UpdateHeroState::Unavailable
        );
        assert_eq!(
            update_hero_state(false, false, true, &json!({"updateAvailable": false})),
            UpdateHeroState::Unavailable
        );
        assert_eq!(
            update_hero_state(false, false, false, &json!({"updateAvailable": true})),
            UpdateHeroState::Available
        );
        assert_eq!(
            update_hero_state(false, false, false, &json!({"updateAvailable": false})),
            UpdateHeroState::UpToDate
        );
        assert_eq!(
            update_hero_state(false, false, false, &Value::Null),
            UpdateHeroState::NotChecked
        );
    }
}
