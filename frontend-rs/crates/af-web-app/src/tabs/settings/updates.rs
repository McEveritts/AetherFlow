use super::*;
use crate::tabs::l10n::{fmt_or_dash, fmt_time};
use af_models::{
    api_network::NetworkStatus,
    api_session::{HealthState, ReadinessReport, ServiceReadiness},
    api_updates::{UpdateCheckResponse, UpdateRunResponse, UpdateState, UpdateStatusResponse},
};
use af_web_core::api::decode_json;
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
    check: Option<&UpdateCheckResponse>,
) -> UpdateHeroState {
    if loading && check.is_none() {
        return UpdateHeroState::Checking;
    }
    if has_transport_error || check_failed {
        return UpdateHeroState::Unavailable;
    }
    match check.and_then(|check| check.update_available) {
        Some(true) => UpdateHeroState::Available,
        Some(false) => UpdateHeroState::UpToDate,
        None if loading => UpdateHeroState::Checking,
        None => UpdateHeroState::NotChecked,
    }
}

fn update_check_failed(check: &UpdateCheckResponse) -> bool {
    check
        .error
        .as_deref()
        .is_some_and(|error| !error.is_empty())
}

fn update_active(state: Option<&UpdateState>) -> bool {
    matches!(state, Some(UpdateState::Running | UpdateState::Queued))
}

/// Whether the hero should say an install is under way: the job is queued or
/// running, or this view launched one and has not seen it finish. A launch whose
/// outcome stayed unverified too long is no longer claimed as installing.
fn update_installing(
    state: Option<&UpdateState>,
    launching: bool,
    uncertain: bool,
    unverified: bool,
) -> bool {
    !unverified && (update_active(state) || launching || uncertain)
}

/// The state word the details line shows: "idle" is the absence of an
/// operation, so it says nothing.
fn reported_state(state: Option<&UpdateState>) -> &str {
    match state {
        None | Some(UpdateState::Idle) => "",
        Some(state) => state.as_str(),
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

/// The server answers 404 `UPDATE_STATUS_ERROR` when the update this browser
/// remembers has no receipt any more; only then may the saved job be dropped.
fn missing_update_receipt(job: &str, status: u16, code: Option<&str>) -> bool {
    !job.is_empty() && status == 404 && code == Some("UPDATE_STATUS_ERROR")
}

/// Whether the server certainly did not start the update. A lost connection, a
/// server error and an accepted launch whose answer cannot be read all leave
/// that open, and the update must not be offered a second time.
fn launch_was_refused(error: &ApiError) -> bool {
    (300..500).contains(&error.status)
}

pub(super) fn update_readiness_endpoint(is_remote: bool) -> &'static str {
    if is_remote {
        "/api/v1/auth/ready"
    } else {
        "/health/ready"
    }
}

/// Fills in `state` and `operation_id` for a server that answers only with the
/// runner's own report.
fn update_status(mut status: UpdateStatusResponse) -> UpdateStatusResponse {
    if status.state.is_none() && !status.status.is_empty() {
        status.state = Some(match status.status.as_str() {
            "succeeded" if status.completed && status.success => UpdateState::Complete,
            "failed" => UpdateState::Failed,
            "recovery_required" => UpdateState::Interrupted,
            "idle" => UpdateState::Idle,
            _ => UpdateState::Running,
        });
    }
    if status.operation_id.is_none() && !status.job_unit.is_empty() {
        status.operation_id = Some(status.job_unit.clone());
    }
    status
}

fn state_of(status: &Option<UpdateStatusResponse>) -> Option<&UpdateState> {
    status.as_ref().and_then(|status| status.state.as_ref())
}

fn operation_of(status: &Option<UpdateStatusResponse>) -> String {
    status
        .as_ref()
        .and_then(|status| status.operation_id.clone())
        .unwrap_or_default()
}

pub(super) async fn api_is_ready_for_server(is_remote: bool) -> bool {
    let path = update_readiness_endpoint(is_remote);
    // An answer that cannot be read is expected here: a proxy may stand in while
    // the server restarts. It counts as not ready.
    let request = Box::pin(async move {
        let (status, database) = if is_remote {
            let report: ServiceReadiness = ApiClient.get_typed(path).await?;
            (report.status, report.database)
        } else {
            let report: ReadinessReport =
                decode_json(ApiClient.public_request(path, "GET", None).await?)?;
            (report.status, report.database)
        };
        Ok::<_, ApiError>(status == HealthState::Ready && database == HealthState::Ok)
    });
    let deadline = Box::pin(gloo_timers::future::TimeoutFuture::new(8000));
    match select(request, deadline).await {
        Either::Left((ready, _)) => ready.unwrap_or(false),
        Either::Right(_) => false,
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
    let check = use_api_typed_when::<Option<UpdateCheckResponse>>(
        can_read_updates,
        Signal::stored("/api/v1/auth/system/update/check".to_string()),
    );
    // One field of the last check, or its default before there is one.
    fn checked<T: Default>(
        check: ApiResource<Option<UpdateCheckResponse>>,
        read: impl FnOnce(&UpdateCheckResponse) -> T,
    ) -> T {
        check
            .data
            .with(|check| check.as_ref().map(read).unwrap_or_default())
    }
    let job = RwSignal::new(if context.can_read_area_untracked(PeerArea::Updates) {
        storage_get(&update_operation_storage_key(
            context.active_server_id.get_untracked().as_deref(),
        ))
        .unwrap_or_default()
    } else {
        String::new()
    });
    let runner_available = RwSignal::new(None::<bool>);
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
            runner_available.set(None);
            return;
        };
        spawn_local(async move {
            let result = ApiClient.get_typed::<NetworkStatus>(path).await;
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
                Ok(network) => runner_available.set(network.runner_available),
                Err(error) => {
                    context.report_mismatch(&error);
                    runner_available.set(None);
                }
            }
        });
    });
    let status = ApiResource {
        data: RwSignal::new(None::<UpdateStatusResponse>),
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
            status.data.set(None);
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
            let result = ApiClient.get_typed(&path).await;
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
                    status.data.set(Some(data));
                    status.error.set(None);
                }
                Err(error) => status.error.set(Some(error)),
            }
            busy_guard.release();
        });
    });
    let status_value = Signal::derive(move || status.data.get().map(update_status));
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
        status.data.set(None);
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
                || status_value.with(|status| update_active(state_of(status))));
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
        if check.data.with(Option::is_some) && check.error.get().is_none() {
            last_check.set(js_sys::Date::now());
        }
    });
    Effect::new(move |_| {
        let current = status_value.get();
        if current.is_some() && status.error.get().is_none() {
            let storage_key =
                update_operation_storage_key(context.active_server_id.get_untracked().as_deref());
            last_status.set(js_sys::Date::now());
            last_retry.set(js_sys::Date::now());
            let state = state_of(&current);
            let operation = operation_of(&current);
            clock.set(js_sys::Date::now());
            if update_active(state) {
                launching.set(true);
            }
            if state == Some(&UpdateState::Running)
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
        let current = status_value.get();
        let state = state_of(&current);
        let unit = job.get();
        if !unit.is_empty()
            && (launching.get() || uncertain.get())
            && operation_of(&current) == unit
            && matches!(
                state,
                Some(UpdateState::Complete | UpdateState::Failed | UpdateState::Interrupted)
            )
            && observed_terminal.get_untracked() != unit
            && status.error.get().is_none()
            && clock.get() - last_status.get() < 15_000.0
            && (state != Some(&UpdateState::Complete) || ready.get())
        {
            observed_terminal.set(unit);
            launching.set(false);
            uncertain.set(false);
            if state == Some(&UpdateState::Complete) {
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
                        current
                            .as_ref()
                            .map(|status| status.error.as_str())
                            .filter(|error| !error.is_empty())
                            .unwrap_or("Update failed; inspect updater logs"),
                    ),
                    true,
                );
            }
        }
    });
    let can_clear_receipt = Signal::derive(move || {
        context.is_admin()
            && can_read_updates.get()
            && !uncertain.get()
            && !launching.get()
            && status.error.with(|error| {
                error.as_ref().is_some_and(|error| {
                    job.with(|unit| {
                        missing_update_receipt(unit, error.status, error.code.as_deref())
                    })
                })
            })
    });
    let clear_receipt = move |_| {
        if !can_clear_receipt.get_untracked() {
            return;
        }
        let key = update_operation_storage_key(context.active_server_id.get_untracked().as_deref());
        let saved = storage_get(&key).unwrap_or_default();
        // Another tab may have started an update since this view loaded.
        let next = if saved == job.get_untracked() {
            storage_set(&key, "");
            String::new()
        } else {
            saved
        };
        status.data.set(None);
        last_status.set(0.0);
        status.error.set(None);
        job.set(next);
        status.refresh();
        check.refresh();
    };
    let can_launch = Signal::derive(move || {
        let Some(release) = check.data.get() else {
            return false;
        };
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
            && status_value.with(|status| {
                matches!(
                    state_of(status),
                    Some(UpdateState::Idle | UpdateState::Failed | UpdateState::Complete)
                )
            })
            && release.update_available == Some(true)
            && !update_check_failed(&release)
            && !release.current_version.is_empty()
            && !release.latest_version.is_empty()
            && release.current_version != release.latest_version
            && draft.with(|d| {
                d.value()
                    .ok()
                    .is_some_and(|v| v["updateChannel"] == d.baseline()["updateChannel"])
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
        previous.set(status_value.with_untracked(operation_of));
        // An uncertain launch must observe the global journal, not a prior
        // completed receipt left over from an earlier update.
        job.set(String::new());
        storage_set(&storage_key, "");
        launch_at.set(js_sys::Date::now());
        ready.set(false);
        spawn_local(async move {
            let result = ApiClient
                .post_typed::<UpdateRunResponse>("/api/v1/admin/system/update/run", None)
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
                Ok(run) => {
                    let unit = run.job_unit;
                    if unit.starts_with("aetherflow-self-update-deploy-") {
                        job.set(unit.clone());
                        storage_set(&storage_key, &unit);
                        uncertain.set(false);
                        confirm.set(false);
                        context.toast(
                            tt(
                                context,
                                if run.message.is_empty() {
                                    "Update accepted"
                                } else {
                                    &run.message
                                },
                            ),
                            false,
                        );
                    } else {
                        context.toast(tt(context, "Update response had no verifiable receipt. Reconnecting to determine its outcome."),true);
                    }
                }
                Err(error) => {
                    if launch_was_refused(&error) {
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
    let check_failed = Signal::derive(move || checked(check, update_check_failed));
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
                state_of(v),
                launching.get(),
                uncertain.get(),
                unverified.get(),
            )
        })
    });
    let hero_state = Signal::derive(move || {
        let installing = status_value.with(|v| {
            update_installing(
                state_of(v),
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
                data.as_ref(),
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
                                        let latest = checked(check, |v| v.latest_version.clone());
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
                                        let latest = checked(check, |v| v.latest_version.clone());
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
                                        let current = checked(check, |v| v.current_version.clone());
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
                                    let current = checked(check, |v| v.current_version.clone());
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
                        {move || {
                            let url = checked(check, |v| v.url.clone().unwrap_or_default());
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
                        }}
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
                        <Show when=move || checked(check, |v| v.update_available == Some(true))>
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
                                {move || checked(check, |v| v.message.clone())}
                            </p>
                            {move || {
                                let retry = checked(check, |v| v.retry_at.clone().unwrap_or_default());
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
                            && status_value.with(|v| {
                                v.as_ref().is_some_and(|status| !status.error.is_empty())
                            })
                    }>
                        <SettingsCallout tone="bad" role="alert" class="af-notice af-notice-danger af-set-hero-callout">
                            {move || status_value.with(|v| {
                                v.as_ref().map(|status| status.error.clone())
                            })}
                        </SettingsCallout>
                    </Show>
                    <Show when=move || can_clear_receipt.get()>
                        <SettingsCallout tone="bad" role="alert" class="af-notice af-notice-danger af-set-hero-callout">
                            <div class="af-set-callout-body">
                                <p class="whitespace-pre-wrap break-words">
                                    {move || status.error.get().map(|error| tt(context, &error.message))}
                                </p>
                                <button
                                    type="button"
                                    class="af-btn af-v2-btn--sm"
                                    data-testid="update-clear-missing-receipt"
                                    on:click=clear_receipt
                                >
                                    {move || tt(context, "Clear missing receipt and recheck")}
                                </button>
                            </div>
                        </SettingsCallout>
                    </Show>
                    <div class="af-set-hero-callout af-set-hero-feedback">
                        <Show when=move || !check.error.get().is_some_and(|error| error.status == 503)>
                            <ResourceFeedback resource=check />
                        </Show>
                        <Show when=move || {
                            !can_clear_receipt.get()
                                && !status.error.get().is_some_and(|error| error.status == 503)
                        }>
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
                            {move || fmt_or_dash(&checked(check, |v| v.current_version.clone()))}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "SettingsUpdates.latestOnChannel")}</dt>
                        <dd class="tabular-nums">
                            {move || {
                                if check_failed.get() {
                                    tt(context, "SettingsUpdates.unavailable")
                                } else {
                                    fmt_or_dash(&checked(check, |v| v.latest_version.clone()))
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
                            !reported_state(state_of(v)).is_empty() || !operation_of(v).is_empty()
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
                                    let state = reported_state(state_of(v));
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
                                            // No server reports a phase.
                                            ("phase", String::new()),
                                            ("receipt", operation_of(v)),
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
                    && checked(check, |v| !v.message.trim().is_empty())
            }>
                <details class="af-disclosure af-v2-disclosure af-v2-panel af-set-notes-panel">
                    <summary class="af-set-notes-summary">
                        <Icon name=IconName::ChevronDown class="af-v2-disclosure-chevron" />
                        <span>{move || tt(context, "SettingsUpdates.releaseNotes")}</span>
                    </summary>
                    <div class="af-set-notes-body">
                        <p class="whitespace-pre-wrap break-words">
                            {move || checked(check, |v| v.message.clone())}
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
    use af_web_core::api::invalid_response;

    fn status(body: Value) -> UpdateStatusResponse {
        update_status(serde_json::from_value(body).unwrap())
    }

    #[test]
    fn a_status_without_a_state_is_read_from_the_runner_report() {
        for (word, completed, success, state) in [
            ("succeeded", true, true, UpdateState::Complete),
            ("succeeded", true, false, UpdateState::Running),
            ("failed", true, false, UpdateState::Failed),
            ("recovery_required", true, false, UpdateState::Interrupted),
            ("idle", true, false, UpdateState::Idle),
            ("activating", false, false, UpdateState::Running),
        ] {
            let status = status(json!({
                "job_unit": "unit", "status": word, "completed": completed,
                "success": success, "error": "", "exit_code": null,
            }));
            assert_eq!(status.state, Some(state), "{word}");
            assert_eq!(status.operation_id.as_deref(), Some("unit"), "{word}");
        }
    }

    #[test]
    fn a_reported_state_wins_and_an_empty_answer_claims_nothing() {
        let current = status(json!({
            "state": "interrupted", "operationId": "op", "job_unit": "unit", "status": "running",
        }));
        assert_eq!(current.state, Some(UpdateState::Interrupted));
        assert_eq!(current.operation_id.as_deref(), Some("op"));

        let empty = Some(status(json!({})));
        assert_eq!(state_of(&empty), None);
        assert_eq!(operation_of(&empty), "");
        assert_eq!(reported_state(state_of(&empty)), "");
    }

    #[test]
    fn a_state_from_a_newer_server_is_shown_and_never_counts_as_installing() {
        let paused = Some(status(json!({"state": "paused", "status": "running"})));
        assert_eq!(reported_state(state_of(&paused)), "paused");
        assert!(!update_installing(state_of(&paused), false, false, false));
    }

    #[test]
    fn a_launch_with_an_unreadable_answer_stays_uncertain() {
        let failed = |status| ApiError {
            status,
            message: "why".into(),
            code: None,
        };
        // An accepted launch answered with an HTML page, and one with other JSON.
        let page = serde_json::from_str::<Value>("<html>").unwrap_err();
        assert!(!launch_was_refused(&invalid_response(page)));
        let list = decode_json::<UpdateRunResponse>(json!("started")).unwrap_err();
        assert!(!launch_was_refused(&list));
        for status in [0, 200, 202, 500, 502, 504] {
            assert!(!launch_was_refused(&failed(status)), "{status}");
        }
        for status in [401, 403, 409, 422] {
            assert!(launch_was_refused(&failed(status)), "{status}");
        }
    }

    #[test]
    fn a_check_that_does_not_say_is_not_reported_as_up_to_date() {
        let hero = |body: Value| {
            let check: UpdateCheckResponse = serde_json::from_value(body).unwrap();
            update_hero_state(false, false, update_check_failed(&check), Some(&check))
        };
        assert_eq!(hero(json!({})), UpdateHeroState::NotChecked);
        assert_eq!(
            hero(json!({"updateAvailable": false})),
            UpdateHeroState::UpToDate
        );
        assert_eq!(
            hero(json!({"updateAvailable": true})),
            UpdateHeroState::Available
        );
        assert_eq!(
            hero(json!({"updateAvailable": false, "error": "github_rate_limited"})),
            UpdateHeroState::Unavailable
        );
        // A check that did not decode is an error, not a result.
        assert_eq!(
            update_hero_state(false, true, false, None),
            UpdateHeroState::Unavailable
        );
        assert_eq!(
            update_hero_state(true, false, false, None),
            UpdateHeroState::Checking
        );
    }
}
