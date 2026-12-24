use super::*;
use af_web_core::{
    models::{
        PackageChannelSelection, PackageLifecycleReceipt, PackageProgress, PackageProgressEvent,
        PackageTargetRequest, PackageUpdateCheck, PackageUpdateList,
    },
    ws::ConnectionState,
};

/// How many two-second ticks a job may stay silent on a working live connection before the
/// page asks for its progress. The server drops messages for a browser that cannot keep up.
const SILENT_TICKS: u32 = 5;

#[derive(Clone, Debug, PartialEq)]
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
    pub(super) fn new(action: &str, ticket: u64, package: &MarketplaceApp) -> Self {
        Self {
            action: action.into(),
            status: phase(action).into(),
            progress: 0.0,
            job_id: String::new(),
            started_at: String::new(),
            baseline: package
                .last_job
                .as_ref()
                .map(|job| JobReport::from(job).identity().to_string())
                .unwrap_or_default(),
            observed: false,
            accepted: false,
            active: true,
            ticket,
            logs: Vec::new(),
            error: None,
            expected_version: package.latest_version.trim().into(),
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
            // It accepted the request, but its answer could not be read.
            (200..=299, _) => "unconfirmed",
            _ => "failed",
        }
        .into();
        self.error = Some(error.message.clone());
    }
    pub(super) fn observe(&mut self, report: JobReport) -> bool {
        if !self.active || !self.accepted {
            return false;
        }
        if !report.action.is_empty() && !action_matches(&self.action, report.action) {
            return false;
        }
        if (!self.job_id.is_empty() && self.job_id != report.job_id)
            || (self.job_id.is_empty()
                && !self.started_at.is_empty()
                && self.started_at != report.started_at)
        {
            return false;
        }
        if self.job_id.is_empty() && self.started_at.is_empty() {
            let incoming = report.identity();
            if !incoming.is_empty() {
                if incoming == self.baseline {
                    return false;
                }
                self.job_id = report.job_id.into();
                self.started_at = report.started_at.into();
            }
        }
        if matches!(report.status, "idle" | "") {
            return false;
        }
        // The server turns an install into a repair when the app is already there,
        // and the catalog reports both as "installing".
        if report.action == "reinstall" {
            self.action = report.action.into();
        }
        let has_identity = !self.job_id.is_empty() || !self.started_at.is_empty();
        if lifecycle(report.status) {
            self.observed = true;
            self.status = phase(&self.action).into();
        } else if matches!(
            report.status,
            "completed" | "failed" | "unconfirmed" | "cancelled" | "interrupted"
        ) {
            // Identity-free legacy receipts are trusted only after observing the active operation.
            if !has_identity && !self.observed {
                return false;
            }
            self.active = false;
            self.status = report.status.into();
            if report.status != "completed" {
                // `message` only names the kind of failure. The installer's own
                // reason, such as a refused downgrade, is in the summary.
                self.error = [report.summary, report.message, report.last_line]
                    .into_iter()
                    .find(|reason| !reason.trim().is_empty())
                    .map(str::to_string);
            } else if self.action == "update"
                && !self.expected_version.is_empty()
                && (report.achieved_version.is_empty() || report.expected_target_version.is_empty())
            {
                self.status = "unconfirmed".into();
                self.error = Some(
                    "The update finished, but its target version could not be confirmed.".into(),
                );
            }
        } else {
            return false;
        }
        if report.status == "completed" {
            self.progress = 100.0;
        } else if let Some(progress) = report.progress {
            self.progress = f64::from(progress.clamp(0, 100));
        }
        if self.active {
            self.error = None;
        }
        self.push_log(
            [report.last_line, report.message]
                .into_iter()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default()
                .into(),
        );
        true
    }
}

/// What the server says about a package job. The progress endpoint reports it and so
/// does the catalog, in the last job of an app.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct JobReport<'a> {
    pub(super) job_id: &'a str,
    pub(super) started_at: &'a str,
    pub(super) action: &'a str,
    pub(super) status: &'a str,
    /// `None` when the source does not report progress.
    pub(super) progress: Option<i32>,
    pub(super) last_line: &'a str,
    pub(super) message: &'a str,
    /// The installer's own reason for a failure.
    pub(super) summary: &'a str,
    pub(super) expected_target_version: &'a str,
    pub(super) achieved_version: &'a str,
}

impl JobReport<'_> {
    fn identity(&self) -> &str {
        if self.job_id.is_empty() {
            self.started_at
        } else {
            self.job_id
        }
    }
}

impl<'a> From<&'a PackageProgress> for JobReport<'a> {
    fn from(progress: &'a PackageProgress) -> Self {
        let last = progress.last_job.as_ref();
        Self {
            job_id: progress.job_id.as_deref().unwrap_or_default(),
            started_at: progress.started_at.as_deref().unwrap_or_default(),
            action: progress.action.as_deref().unwrap_or_default(),
            status: &progress.status,
            progress: Some(progress.progress),
            last_line: progress.last_line.as_deref().unwrap_or_default(),
            message: progress.message.as_deref().unwrap_or_default(),
            summary: last
                .and_then(|job| job.sanitized_summary.as_deref())
                .unwrap_or_default(),
            expected_target_version: last
                .and_then(|job| job.expected_target_version.as_deref())
                .unwrap_or_default(),
            achieved_version: last
                .and_then(|job| job.achieved_version.as_deref())
                .unwrap_or_default(),
        }
    }
}

impl<'a> From<&'a PackageProgressEvent> for JobReport<'a> {
    fn from(event: &'a PackageProgressEvent) -> Self {
        Self {
            job_id: &event.job_id,
            started_at: &event.started_at,
            action: &event.action,
            status: &event.status,
            progress: Some(event.progress),
            last_line: &event.line,
            ..Self::default()
        }
    }
}

impl<'a> From<&'a MarketplaceJobOutcome> for JobReport<'a> {
    fn from(outcome: &'a MarketplaceJobOutcome) -> Self {
        Self {
            job_id: &outcome.job_id,
            started_at: &outcome.started_at,
            action: &outcome.action,
            status: &outcome.status,
            summary: outcome.sanitized_summary.as_deref().unwrap_or_default(),
            expected_target_version: outcome
                .expected_target_version
                .as_deref()
                .unwrap_or_default(),
            achieved_version: outcome.achieved_version.as_deref().unwrap_or_default(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct MarketplaceOps {
    pub(super) context: AppContext,
    pub(super) catalog: ApiResource<MarketplaceCatalog>,
    pub(super) jobs: RwSignal<BTreeMap<String, PackageJob>>,
    pub(super) submitting: RwSignal<BTreeSet<String>>,
    pub(super) saving_channel: RwSignal<BTreeSet<String>>,
    pub(super) confirmed_channels: RwSignal<BTreeMap<String, (u64, String)>>,
    pub(super) checking: RwSignal<BTreeSet<String>>,
    pub(super) ticket: RwSignal<u64>,
    pub(super) write_epoch: RwSignal<u64>,
    pub(super) poll_epoch: RwSignal<u64>,
    pub(super) polling: RwSignal<bool>,
    /// Ticks since each active job was last heard of.
    pub(super) silence: StoredValue<BTreeMap<String, u32>>,
    pub(super) deployment: RwSignal<Option<String>>,
    pub(super) drawer: RwSignal<bool>,
}
impl MarketplaceOps {
    pub(super) fn start(self, package: MarketplaceApp, action: &'static str) {
        self.start_with_purge(package, action, false);
    }
    pub(super) fn start_with_purge(
        self,
        package: MarketplaceApp,
        action: &'static str,
        purge: bool,
    ) {
        let context = self.context;
        let id = package.id.clone();
        let was_installed = installed(&package);
        let retained_purge_blocked = action == "uninstall"
            && !was_installed
            && !(purge && can_purge_retained_data(&package));
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || id.is_empty()
            || !managed_inventory(&package)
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
            let target = package.latest_version;
            let body = (action == "update" && !target.trim().is_empty()).then(|| {
                json!(PackageTargetRequest {
                    expected_target_version: Some(target),
                    target_version: None,
                })
            });
            let result = ApiClient
                .post_typed::<PackageLifecycleReceipt>(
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
                            job.job_id = receipt.job_id.clone();
                            job.started_at = receipt.started_at.clone();
                            job.push_log(receipt.message.clone());
                        }
                    });
                    // The live connection often reports the job before this answer arrives.
                    match context.live_package_job(&id, &receipt.job_id, &receipt.started_at) {
                        Some(event) => self.follow(&event),
                        None => {
                            context.publish_package_progress(PackageProgressEvent {
                                package_id: id.clone(),
                                job_id: receipt.job_id,
                                started_at: receipt.started_at,
                                action: receipt.action,
                                status: receipt.status,
                                line: receipt.message,
                                ..Default::default()
                            });
                        }
                    }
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
                    if !self.is_live() {
                        self.poll(|_| true);
                    }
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
    /// Checks one app, or all of them.
    pub(super) fn check_updates(self, id: Option<String>) {
        if !self.context.is_admin_untracked()
            || !self.context.can_write_area_untracked(PeerArea::Marketplace)
        {
            return;
        }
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
            let result = match &id {
                Some(id) => {
                    let path = format!(
                        "/api/v1/admin/packages/{}/check-update",
                        js_sys::encode_uri_component(id)
                    );
                    ApiClient
                        .post_typed::<PackageUpdateCheck>(&path, None)
                        .await
                        .map(drop)
                }
                None => ApiClient
                    .post_typed::<PackageUpdateList>("/api/v1/admin/packages/updates/check", None)
                    .await
                    .map(drop),
            };
            if self.checking.is_disposed() || !fence.is_valid() {
                return;
            }
            checking_guard.release();
            match result {
                Ok(()) => self.context.toast(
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
    pub(super) fn set_channel(self, package: MarketplaceApp, target_channel: String) {
        let context = self.context;
        let id = package.id.clone();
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
            || has_active_lifecycle_status(&package.status)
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
        let package_name = app_name(&package).to_string();
        let fallback_options = channel_options(&package.update_channels);
        spawn_local(async move {
            let encoded = js_sys::encode_uri_component(&id)
                .as_string()
                .unwrap_or_default();
            let result = ApiClient
                .put_typed::<PackageChannelSelection>(&channel_path(&encoded), Some(&body))
                .await;
            if self.saving_channel.is_disposed() || !fence.is_valid() {
                return;
            }
            saving_guard.release();
            match result {
                Ok(selection) => {
                    let confirmed = af_web_core::models::normalize_selected_channel(
                        &selection.selected_channel,
                    )
                    .unwrap_or(normalized_target);
                    let payload_options = channel_options(&selection.update_channels);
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
    fn announce(self, id: &str, status: &str, error: Option<String>) {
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
    fn is_live(self) -> bool {
        self.context.connection.get_untracked() == ConnectionState::Connected
    }
    /// Shows a line that the live connection brought. The end of a job is left to the
    /// catalogue, which is read again at that moment and knows why a job failed.
    pub(super) fn follow(self, event: &PackageProgressEvent) {
        if event.finished_at.is_some() || !lifecycle(&event.status) {
            return;
        }
        self.jobs.maybe_update(|jobs| {
            let shown = jobs
                .get_mut(&event.package_id)
                .is_some_and(|job| job.observe(JobReport::from(event)));
            if shown {
                self.silence.update_value(|silence| {
                    silence.remove(&event.package_id);
                });
            }
            shown
        });
    }
    /// Records the end of a job that a poll or the catalogue found. It reloads the
    /// Marketplace unless the live connection has already reported that end.
    /// Returns whether it did.
    pub(super) fn ended(self, id: &str, job: &PackageJob) -> bool {
        self.announce(id, &job.status, job.error.clone());
        self.context.publish_package_progress(PackageProgressEvent {
            package_id: id.into(),
            job_id: job.job_id.clone(),
            started_at: job.started_at.clone(),
            action: job.action.clone(),
            status: job.status.clone(),
            finished_at: Some(String::new()),
            ..Default::default()
        })
    }
    /// Runs every two seconds. The live connection reports each step of a job, so the page
    /// asks for it only when that connection is down or a job has gone silent.
    pub(super) fn tick(self) {
        let context = self.context;
        let live = self.is_live();
        let loading = self.catalog.loading.get_untracked();
        let mut due = BTreeSet::new();
        let mut reload = false;
        self.jobs.with_untracked(|jobs| {
            self.silence.update_value(|silence| {
                silence.retain(|id, _| jobs.get(id).is_some_and(|job| job.active));
                for (id, job) in jobs.iter().filter(|(_, job)| job.active && job.accepted) {
                    let ticks = silence.entry(id.clone()).or_default();
                    *ticks += 1;
                    let has_ended = context
                        .live_package_job(id, &job.job_id, &job.started_at)
                        .is_some_and(|event| event.finished_at.is_some());
                    if !live || (has_ended && !loading) || *ticks >= SILENT_TICKS {
                        *ticks = 0;
                        due.insert(id.clone());
                    }
                    // Only the catalogue can resolve a job whose progress cannot be read, or
                    // one that an older server did not name.
                    reload |=
                        job.error.is_some() || (job.job_id.is_empty() && job.started_at.is_empty());
                }
            });
        });
        if !due.is_empty() {
            self.poll(|id| due.contains(id));
        }
        if reload && !loading {
            self.catalog.refresh();
        }
    }
    /// Asks for the progress of the active jobs that `wanted` picks.
    fn poll(self, wanted: impl Fn(&str) -> bool) {
        let context = self.context;
        if self.polling.get_untracked() || !context.can_read_area_untracked(PeerArea::Marketplace) {
            return;
        }
        let jobs = self.jobs.with_untracked(|jobs| {
            jobs.iter()
                .filter(|(id, j)| j.active && j.accepted && wanted(id))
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
                let result = ApiClient.get_typed::<PackageProgress>(&url).await;
                if self.jobs.is_disposed() || !fence.is_valid() {
                    return;
                }
                let report = match &result {
                    Ok(progress) => Ok(JobReport::from(progress)),
                    Err(error)
                        if !job_id.is_empty()
                            && error.status == 404
                            && error.code.as_deref() == Some("PACKAGE_JOB_NOT_FOUND") =>
                    {
                        Ok(JobReport {
                            job_id: &job_id,
                            status: "unconfirmed",
                            message: &error.message,
                            ..Default::default()
                        })
                    }
                    Err(error) => Err(error),
                };
                match report {
                    Ok(report) => {
                        let mut finished = None;
                        self.jobs.update(|jobs| {
                            if let Some(job) = jobs
                                .get_mut(&id)
                                .filter(|job| job.ticket == ticket && job.active)
                            {
                                if job.observe(report) && !job.active {
                                    finished = Some(job.clone());
                                }
                            }
                        });
                        if let Some(job) = finished {
                            // A poll comes first only when the catalogue did not show the end.
                            if !self.ended(&id, &job) {
                                context.marketplace_revision.update(|r| *r += 1);
                            }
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
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::api::ApiError;

    fn observe(job: &mut PackageJob, progress: Value) -> bool {
        let progress: PackageProgress = serde_json::from_value(progress).unwrap();
        job.observe(JobReport::from(&progress))
    }

    fn running(action: &str, job_id: &str) -> PackageJob {
        let mut job = PackageJob::new(action, 1, &MarketplaceApp::default());
        job.accepted = true;
        job.job_id = job_id.into();
        job
    }

    #[test]
    fn a_repair_seen_as_an_install_keeps_reporting_progress_and_finishes() {
        // After a page reload the catalog only says "installing".
        let mut job = running("install", "repair-1");
        assert!(observe(
            &mut job,
            json!({
                "job_id": "repair-1", "action": "reinstall", "status": "installing", "progress": 40
            })
        ));
        assert_eq!((job.action.as_str(), job.progress), ("reinstall", 40.0));
        assert!(observe(
            &mut job,
            json!({
                "job_id": "repair-1", "action": "reinstall", "status": "completed"
            })
        ));
        assert!(!job.active);

        let mut install = running("install", "install-1");
        assert!(!observe(
            &mut install,
            json!({
                "job_id": "repair-1", "action": "reinstall", "status": "completed"
            })
        ));
        assert_eq!(install.action, "install");
        let mut repair = running("reinstall", "repair-2");
        assert!(!observe(
            &mut repair,
            json!({
                "job_id": "repair-2", "action": "remove", "status": "completed"
            })
        ));
    }

    #[test]
    fn a_failure_shows_the_installers_reason_from_the_poll_and_from_the_catalog() {
        let refused = "Cannot be downgraded from 2.0.0 to 1.0.0";
        let mut polled = running("update", "update-0");
        assert!(observe(
            &mut polled,
            json!({
                "job_id": "update-0", "action": "update", "status": "failed",
                "message": "The package installer failed.", "last_line": "The package installer failed.",
                "last_job": {"job_id": "update-0", "sanitized_summary": refused}
            })
        ));
        assert_eq!(polled.error.as_deref(), Some(refused));
        // Accounts without diagnostics get no summary, only the general message.
        let mut redacted = running("update", "update-0");
        assert!(observe(
            &mut redacted,
            json!({
                "job_id": "update-0", "action": "update", "status": "failed",
                "message": "Operation failed.", "last_job": {"sanitized_summary": null}
            })
        ));
        assert_eq!(redacted.error.as_deref(), Some("Operation failed."));

        let mut job = running("update", "update-1");
        assert!(job.observe(JobReport::from(&MarketplaceJobOutcome {
            job_id: "update-1".into(),
            action: "update".into(),
            status: "failed".into(),
            started_at: "2026-01-01T12:00:00Z".into(),
            finished_at: "2026-01-01T12:01:00Z".into(),
            sanitized_summary: Some("Not enough disk space".into()),
            ..Default::default()
        })));
        assert_eq!(job.error.as_deref(), Some("Not enough disk space"));

        // Without a reason the card falls back to its own "Last update: failed" note.
        let mut silent = running("update", "update-2");
        assert!(observe(
            &mut silent,
            json!({
                "job_id": "update-2", "action": "update", "status": "failed"
            })
        ));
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
            // The answer to an accepted request could not be read.
            (202, "", "unconfirmed"),
        ] {
            let mut job = PackageJob::new("update", 1, &MarketplaceApp::default());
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

    #[test]
    fn a_finished_update_must_name_the_version_it_reached() {
        let update = || {
            let mut job = running("update", "update-1");
            job.expected_version = "2.0.0".into();
            job
        };
        let finished = |last_job: Value| {
            json!({
                "job_id": "update-1", "action": "update", "status": "completed", "progress": 100,
                "last_job": last_job
            })
        };
        let mut confirmed = update();
        assert!(observe(
            &mut confirmed,
            finished(json!({"expected_target_version": "2.0.0", "achieved_version": "2.0.0"}))
        ));
        assert_eq!(
            (confirmed.status.as_str(), confirmed.error),
            ("completed", None)
        );
        let mut unproven = update();
        assert!(observe(&mut unproven, finished(json!({}))));
        assert_eq!(unproven.status, "unconfirmed");
        assert!(unproven.error.is_some());
    }

    #[test]
    fn an_app_remembers_which_job_was_its_last() {
        let last_job = MarketplaceJobOutcome {
            job_id: "old".into(),
            status: "completed".into(),
            ..Default::default()
        };
        let mut job = PackageJob::new(
            "reinstall",
            1,
            &MarketplaceApp {
                last_job: Some(last_job.clone()),
                ..Default::default()
            },
        );
        job.accepted = true;
        assert!(!job.observe(JobReport::from(&last_job)));
        assert!(job.active);
    }
}
