use super::*;

#[derive(Clone, Debug)]
pub(super) struct PackageJob {
    pub(super) action: String,
    pub(super) status: String,
    pub(super) progress: f64,
    pub(super) job_id: String,
    pub(super) started_at: String,
    pub(super) baseline: String,
    pub(super) observed: bool,
    pub(super) accepted: bool,
    pub(super) active: bool,
    pub(super) ticket: u64,
    pub(super) logs: Vec<String>,
    pub(super) error: Option<String>,
    pub(super) expected_version: String,
    pub(super) was_installed: bool,
}
impl PackageJob {
    pub(super) fn new(action: &str, ticket: u64, package: &Value) -> Self {
        Self {
            action: action.into(),
            status: phase(action).into(),
            progress: 0.0,
            job_id: String::new(),
            started_at: String::new(),
            baseline: identity(&package["last_job"]),
            observed: false,
            accepted: false,
            active: true,
            ticket,
            logs: Vec::new(),
            error: None,
            expected_version: field(package, &["latest_version"]),
            was_installed: installed(package),
        }
    }
    pub(super) fn push_log(&mut self, line: String) {
        if !line.is_empty() && self.logs.last() != Some(&line) {
            self.logs.push(line);
            if self.logs.len() > 400 {
                self.logs.remove(0);
            }
        }
    }
    pub(super) fn reject(&mut self, error: &af_web_core::api::ApiError) {
        self.active = false;
        // The server refused before it started anything, so the app itself did not fail.
        self.status = match (error.status, error.code.as_deref()) {
            (409, _) | (503, Some("STATUS_UNAVAILABLE")) => "idle",
            _ => "failed",
        }
        .into();
        self.error = Some(error.message.clone());
    }
    pub(super) fn observe(&mut self, payload: &Value) -> bool {
        if !self.active || !self.accepted {
            return false;
        }
        let payload = lifecycle_payload(payload);
        let payload = &payload;
        let actual_action = field(payload, &["action"]);
        if !actual_action.is_empty() && !action_matches(&self.action, &actual_action) {
            return false;
        }
        let actual_id = field(payload, &["job_id"]);
        let actual_start = field(payload, &["started_at"]);
        if (!self.job_id.is_empty() && self.job_id != actual_id)
            || (self.job_id.is_empty()
                && !self.started_at.is_empty()
                && self.started_at != actual_start)
        {
            return false;
        }
        if self.job_id.is_empty() && self.started_at.is_empty() {
            let incoming = identity(payload);
            if !incoming.is_empty() {
                if incoming == self.baseline {
                    return false;
                }
                self.job_id = actual_id;
                self.started_at = actual_start;
            }
        }
        let status = field(payload, &["status"]);
        if status == "idle" || status.is_empty() {
            return false;
        }
        // The server turns an install into a repair when the app is already there,
        // and the catalog reports both as "installing".
        if actual_action == "reinstall" {
            self.action = actual_action;
        }
        let has_identity = !self.job_id.is_empty() || !self.started_at.is_empty();
        if lifecycle(&status) {
            self.observed = true;
            self.status = phase(&self.action).into();
        } else if matches!(
            status.as_str(),
            "completed" | "failed" | "unconfirmed" | "cancelled" | "interrupted"
        ) {
            // Identity-free legacy receipts are trusted only after observing the active operation.
            if !has_identity && !self.observed {
                return false;
            }
            self.active = false;
            self.status = status.clone();
            if status == "completed" {
                self.progress = 100.0;
            }
            // The progress endpoint nests the receipt; the catalog sends it as is.
            let outcome = payload
                .get("last_job")
                .filter(|v| v.is_object())
                .unwrap_or(payload);
            if status != "completed" {
                // `message` only names the kind of failure. The installer's own
                // reason, such as a refused downgrade, is in the summary.
                self.error = [
                    field(outcome, &["sanitized_summary"]),
                    field(payload, &["message", "last_line", "error"]),
                ]
                .into_iter()
                .find(|reason| !reason.is_empty());
            }
            if status == "completed" && self.action == "update" {
                let achieved = field(outcome, &["achieved_version"]);
                let expected = field(outcome, &["expected_target_version"]);
                if outcome["target_unconfirmed"] == true
                    || outcome["target_mismatch"] == true
                    || (!self.expected_version.is_empty()
                        && (achieved.is_empty() || expected.is_empty()))
                {
                    self.status = "unconfirmed".into();
                    self.error = Some(
                        "The update finished, but its target version could not be confirmed."
                            .into(),
                    );
                }
            }
        } else {
            return false;
        }
        if let Some(progress) = payload["progress"].as_f64().filter(|n| n.is_finite()) {
            self.progress = progress.clamp(0.0, 100.0);
        }
        if self.active {
            self.error = None;
        }
        self.push_log(field(payload, &["last_line", "log_line", "message"]));
        true
    }
}

#[derive(Clone, Copy)]
pub(super) struct MarketplaceOps {
    pub(super) context: AppContext,
    pub(super) catalog: ApiResource,
    pub(super) jobs: RwSignal<BTreeMap<String, PackageJob>>,
    pub(super) submitting: RwSignal<BTreeSet<String>>,
    pub(super) saving_channel: RwSignal<BTreeSet<String>>,
    pub(super) confirmed_channels: RwSignal<BTreeMap<String, (u64, String)>>,
    pub(super) checking: RwSignal<BTreeSet<String>>,
    pub(super) ticket: RwSignal<u64>,
    pub(super) write_epoch: RwSignal<u64>,
    pub(super) poll_epoch: RwSignal<u64>,
    pub(super) polling: RwSignal<bool>,
    pub(super) deployment: RwSignal<Option<String>>,
    pub(super) drawer: RwSignal<bool>,
}
impl MarketplaceOps {
    pub(super) fn start(self, package: Value, action: &'static str) {
        self.start_with_purge(package, action, false);
    }
    pub(super) fn start_with_purge(self, package: Value, action: &'static str, purge: bool) {
        let context = self.context;
        let id = field(&package, &["id"]);
        let was_installed = installed(&package);
        let retained_purge_blocked = action == "uninstall"
            && !was_installed
            && !(purge && can_purge_retained_data(&package));
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || id.is_empty()
            || package["inventory_authenticated"] == false
            || package["inventory_known"] == false
            || (action == "install" && retired_uninstalled(&package))
            || retained_purge_blocked
            || self.submitting.with_untracked(|set| set.contains(&id))
            || self.saving_channel.with_untracked(|set| set.contains(&id))
            || self
                .jobs
                .with_untracked(|jobs| jobs.get(&id).is_some_and(|job| job.active))
        {
            return;
        }
        let write_epoch = self.write_epoch.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Marketplace,
            true,
            true,
            self.write_epoch,
            write_epoch,
        );
        self.ticket.update(|n| *n = n.wrapping_add(1));
        let ticket = self.ticket.get_untracked();
        self.submitting.update(|set| {
            set.insert(id.clone());
        });
        let mut submitting_guard = crate::tabs::busy::SetBusyGuard::for_generation(
            self.submitting,
            id.clone(),
            self.write_epoch,
            write_epoch,
        );
        self.jobs.update(|jobs| {
            jobs.insert(id.clone(), PackageJob::new(action, ticket, &package));
        });
        spawn_local(async move {
            let target = field(&package, &["latest_version"]);
            let body = (action == "update" && !target.is_empty())
                .then(|| json!({"expected_target_version":target}));
            let result = ApiClient
                .post(
                    &lifecycle_path(
                        &js_sys::encode_uri_component(&id)
                            .as_string()
                            .unwrap_or_default(),
                        action,
                        purge,
                    ),
                    body.as_ref(),
                )
                .await;
            if self.jobs.is_disposed() || !fence.is_valid() {
                return;
            }
            submitting_guard.release();
            match result {
                Ok(receipt) => {
                    self.jobs.update(|jobs| {
                        if let Some(job) = jobs.get_mut(&id).filter(|j| j.ticket == ticket) {
                            job.accepted = true;
                            job.job_id = field(&receipt, &["job_id"]);
                            job.started_at = field(&receipt, &["started_at"]);
                            job.push_log(field(&receipt, &["message"]));
                        }
                    });
                    let message = match action {
                        "install" => tt_with(
                            context,
                            "Installation started for {id}",
                            &[("id", &(id).to_string())],
                        ),
                        "reinstall" => tt_with(
                            context,
                            "Repair started for {id}",
                            &[("id", &(id).to_string())],
                        ),
                        "update" => tt_with(
                            context,
                            "Update started for {id}",
                            &[("id", &(id).to_string())],
                        ),
                        _ if purge && !was_installed => tt_with(
                            context,
                            "Data purge started for {id}",
                            &[("id", &(id).to_string())],
                        ),
                        _ => tt_with(
                            context,
                            "Uninstall started for {id}",
                            &[("id", &(id).to_string())],
                        ),
                    };
                    context.toast(tt(context, &message), false);
                    self.catalog.refresh();
                    self.poll();
                }
                Err(error) => {
                    self.jobs.update(|jobs| {
                        if let Some(job) = jobs.get_mut(&id).filter(|j| j.ticket == ticket) {
                            job.reject(&error);
                        }
                    });
                    context.toast(tt(context, &error.message), true);
                    self.catalog.refresh();
                }
            }
        });
    }
    pub(super) fn check_updates(self, package: Option<Value>) {
        if !self.context.is_admin_untracked()
            || !self.context.can_write_area_untracked(PeerArea::Marketplace)
        {
            return;
        }
        let id = package.as_ref().map(|p| field(p, &["id"]));
        if id.as_ref().is_some_and(String::is_empty) {
            return;
        }
        let key = id.clone().unwrap_or_default();
        if self.checking.with_untracked(|set| set.contains(&key)) {
            return;
        }
        let write_epoch = self.write_epoch.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            self.context,
            PeerArea::Marketplace,
            true,
            true,
            self.write_epoch,
            write_epoch,
        );
        self.checking.update(|set| {
            set.insert(key.clone());
        });
        let mut checking_guard = crate::tabs::busy::SetBusyGuard::for_generation(
            self.checking,
            key,
            self.write_epoch,
            write_epoch,
        );
        spawn_local(async move {
            let path = match &id {
                Some(id) => format!(
                    "/api/v1/admin/packages/{}/check-update",
                    js_sys::encode_uri_component(id)
                ),
                None => "/api/v1/admin/packages/updates/check".into(),
            };
            let result = ApiClient.post(&path, None).await;
            if self.checking.is_disposed() || !fence.is_valid() {
                return;
            }
            checking_guard.release();
            match result {
                Ok(_) => self.context.toast(
                    match id {
                        Some(id) => tt_with(
                            self.context,
                            "Update check completed for {id}",
                            &[("id", &(id).to_string())],
                        ),
                        None => tt(self.context, "Catalog update check completed"),
                    },
                    false,
                ),
                Err(error) => self.context.toast(tt(self.context, &error.message), true),
            }
            self.catalog.refresh();
        });
    }
    pub(super) fn set_channel(self, package: Value, target_channel: String) {
        let context = self.context;
        let id = field(&package, &["id"]);
        let Ok(body) = channel_request_body(&target_channel) else {
            return;
        };
        let normalized_target = normalized_channel(&target_channel);
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || id.is_empty()
            || !is_authenticated_inventory(&package)
            || self.submitting.with_untracked(|set| set.contains(&id))
            || self.saving_channel.with_untracked(|set| set.contains(&id))
            || self
                .jobs
                .with_untracked(|jobs| jobs.get(&id).is_some_and(|job| job.active))
            || has_active_lifecycle_status(package["status"].as_str().unwrap_or_default())
        {
            return;
        }
        let write_epoch = self.write_epoch.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Marketplace,
            true,
            true,
            self.write_epoch,
            write_epoch,
        );
        self.saving_channel.update(|set| {
            set.insert(id.clone());
        });
        let mut saving_guard = crate::tabs::busy::SetBusyGuard::for_generation(
            self.saving_channel,
            id.clone(),
            self.write_epoch,
            write_epoch,
        );
        let package_name = field(&package, &["name", "id"]);
        let fallback_options = package_channel_options(&package);
        spawn_local(async move {
            let encoded = js_sys::encode_uri_component(&id)
                .as_string()
                .unwrap_or_default();
            let result = ApiClient.put(&channel_path(&encoded), Some(&body)).await;
            if self.saving_channel.is_disposed() || !fence.is_valid() {
                return;
            }
            saving_guard.release();
            match result {
                Ok(payload) => {
                    let confirmed = payload["selected_channel"]
                        .as_str()
                        .and_then(|s| af_web_core::models::normalize_selected_channel(s).ok())
                        .unwrap_or(normalized_target);
                    let payload_options = package_channel_options(&payload);
                    let options = if payload_options.is_empty() {
                        &fallback_options
                    } else {
                        &payload_options
                    };
                    let channel_label = localized_channel_label(context, options, confirmed);
                    self.catalog.refresh();
                    let target_rev = self.catalog.revision.get_untracked();
                    self.confirmed_channels.update(|map| {
                        map.insert(id, (target_rev, confirmed.to_string()));
                    });
                    context.toast_with(
                        "Marketplace.channelSwitched",
                        &[("name", &package_name), ("channel", &channel_label)],
                        false,
                    );
                }
                Err(error) => {
                    context.toast(tt(context, &error.message), true);
                    self.catalog.refresh();
                }
            }
        });
    }
    /// Reports the end of an operation. The progress poll and the catalog both
    /// resolve jobs, and only the one that comes first sees the transition.
    pub(super) fn announce(self, id: &str, status: &str, error: Option<String>) {
        let context = self.context;
        let message = if status == "completed" {
            tt_with(context, "Operation completed for {id}", &[("id", id)])
        } else {
            error
                .map(|message| tt(context, &message))
                .unwrap_or_else(|| {
                    tt_with(
                        context,
                        "Operation {status} for {id}",
                        &[("status", &tt(context, status)), ("id", id)],
                    )
                })
        };
        context.toast(message, status != "completed");
    }
    pub(super) fn poll(self) {
        let context = self.context;
        if self.polling.get_untracked() || !context.can_read_area_untracked(PeerArea::Marketplace) {
            return;
        }
        let jobs = self.jobs.with_untracked(|jobs| {
            jobs.iter()
                .filter(|(_, j)| j.active && j.accepted)
                .map(|(id, j)| (id.clone(), j.ticket, j.job_id.clone()))
                .collect::<Vec<_>>()
        });
        if jobs.is_empty() {
            return;
        }
        self.poll_epoch
            .update(|epoch| *epoch = epoch.wrapping_add(1));
        let poll_ticket = self.poll_epoch.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Marketplace,
            false,
            false,
            self.poll_epoch,
            poll_ticket,
        );
        self.polling.set(true);
        let mut polling_guard = crate::tabs::busy::BusyGuard::for_generation(
            self.polling,
            self.poll_epoch,
            poll_ticket,
        );
        spawn_local(async move {
            let mut changed = false;
            for (id, ticket, job_id) in jobs {
                if self.jobs.is_disposed() || !fence.is_valid() {
                    return;
                }
                let mut url = format!(
                    "/api/v1/auth/packages/{}/progress",
                    js_sys::encode_uri_component(&id)
                );
                if !job_id.is_empty() {
                    url.push_str(&format!(
                        "?job_id={}",
                        js_sys::encode_uri_component(&job_id)
                    ));
                }
                let result = match ApiClient.get(&url).await {
                    Err(error)
                        if !job_id.is_empty()
                            && error.status == 404
                            && error.code.as_deref() == Some("PACKAGE_JOB_NOT_FOUND") =>
                    {
                        Ok(json!({
                            "job_id": job_id,
                            "status": "unconfirmed",
                            "message": error.message,
                        }))
                    }
                    other => other,
                };
                if self.jobs.is_disposed() || !fence.is_valid() {
                    return;
                }
                match result {
                    Ok(payload) => {
                        let mut finished = None;
                        self.jobs.update(|jobs| {
                            if let Some(job) = jobs
                                .get_mut(&id)
                                .filter(|job| job.ticket == ticket && job.active)
                            {
                                if job.observe(&payload) && !job.active {
                                    finished = Some((job.status.clone(), job.error.clone()));
                                }
                            }
                        });
                        if let Some((status, error)) = finished {
                            changed = true;
                            self.announce(&id, &status, error);
                        }
                    }
                    Err(error) => self.jobs.update(|jobs| {
                        if let Some(job) = jobs
                            .get_mut(&id)
                            .filter(|job| job.ticket == ticket && job.active)
                        {
                            job.error = Some(tt_with(
                                context,
                                "Progress unavailable: {error}. Retrying…",
                                &[("error", &(error.message).to_string())],
                            ));
                        }
                    }),
                }
            }
            if self.polling.is_disposed() || !fence.is_valid() {
                return;
            }
            polling_guard.release();
            if changed {
                self.catalog.refresh();
                context.marketplace_revision.update(|r| *r += 1);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::api::ApiError;

    fn running(action: &str, job_id: &str) -> PackageJob {
        let mut job = PackageJob::new(action, 1, &json!({}));
        job.accepted = true;
        job.job_id = job_id.into();
        job
    }

    #[test]
    fn a_repair_seen_as_an_install_keeps_reporting_progress_and_finishes() {
        // After a page reload the catalog only says "installing".
        let mut job = running("install", "repair-1");
        assert!(job.observe(&json!({
            "job_id": "repair-1", "action": "reinstall", "status": "installing", "progress": 40
        })));
        assert_eq!((job.action.as_str(), job.progress), ("reinstall", 40.0));
        assert!(job.observe(&json!({
            "job_id": "repair-1", "action": "reinstall", "status": "completed"
        })));
        assert!(!job.active);

        let mut install = running("install", "install-1");
        assert!(!install.observe(&json!({
            "job_id": "repair-1", "action": "reinstall", "status": "completed"
        })));
        assert_eq!(install.action, "install");
        let mut repair = running("reinstall", "repair-2");
        assert!(!repair.observe(&json!({
            "job_id": "repair-2", "action": "remove", "status": "completed"
        })));
    }

    #[test]
    fn a_failure_shows_the_installers_reason_from_the_poll_and_from_the_catalog() {
        let refused = "Cannot be downgraded from 2.0.0 to 1.0.0";
        let mut polled = running("update", "update-0");
        assert!(polled.observe(&json!({
            "job_id": "update-0", "action": "update", "status": "failed",
            "message": "The package installer failed.", "last_line": "The package installer failed.",
            "last_job": {"job_id": "update-0", "sanitized_summary": refused}
        })));
        assert_eq!(polled.error.as_deref(), Some(refused));
        // Accounts without diagnostics get no summary, only the general message.
        let mut redacted = running("update", "update-0");
        assert!(redacted.observe(&json!({
            "job_id": "update-0", "action": "update", "status": "failed",
            "message": "Operation failed.", "last_job": {"sanitized_summary": null}
        })));
        assert_eq!(redacted.error.as_deref(), Some("Operation failed."));

        let mut job = running("update", "update-1");
        assert!(job.observe(&json!({
            "job_id": "update-1", "action": "update", "status": "failed",
            "started_at": "2026-01-01T12:00:00Z", "finished_at": "2026-01-01T12:01:00Z",
            "sanitized_summary": "Not enough disk space"
        })));
        assert_eq!(job.error.as_deref(), Some("Not enough disk space"));

        // Without a reason the card falls back to its own "Last update: failed" note.
        let mut silent = running("update", "update-2");
        assert!(silent.observe(&json!({
            "job_id": "update-2", "action": "update", "status": "failed"
        })));
        assert_eq!((silent.active, silent.error), (false, None));
    }

    #[test]
    fn a_refused_request_does_not_mark_the_app_as_failed() {
        for (status, code, expected) in [
            (409, "LIFECYCLE_ADMISSION_UNAVAILABLE", "idle"),
            (409, "SYSTEM_UPDATE_IN_PROGRESS", "idle"),
            (409, "CONFLICT", "idle"),
            (503, "STATUS_UNAVAILABLE", "idle"),
            (500, "INTERNAL_ERROR", "failed"),
        ] {
            let mut job = PackageJob::new("update", 1, &json!({}));
            job.reject(&ApiError {
                status,
                message: "Retry later".into(),
                code: Some(code.into()),
            });
            assert_eq!(
                (job.active, job.status.as_str()),
                (false, expected),
                "{code}"
            );
            assert_eq!(job.error.as_deref(), Some("Retry later"));
        }
    }
}
