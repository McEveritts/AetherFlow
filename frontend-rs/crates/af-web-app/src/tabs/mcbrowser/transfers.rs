mod upload;

use super::*;

pub(crate) const MAX_CONCURRENT_UPLOADS: usize = 3;

fn format_upload_limit(limit_bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    if limit_bytes > 0 && limit_bytes.is_multiple_of(GIB) {
        format!("{} GiB", limit_bytes / GIB)
    } else {
        bytes(limit_bytes)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransferStatus {
    Queued,
    Preparing,
    Uploading,
    Paused,
    Completed,
    Failed,
    Uncertain,
    Cancelled,
    Cancelling,
}
impl TransferStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Preparing => "Preparing",
            Self::Uploading => "Uploading",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Uncertain => "Check server state",
            Self::Cancelled => "Cancelled",
            Self::Cancelling => "Cancelling",
        }
    }
    pub(super) fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}
#[derive(Clone)]
pub(super) struct TransferRow {
    pub(super) id: u64,
    pub(super) path: String,
    pub(super) size: u64,
    pub(super) sent: u64,
    pub(super) rate: f64,
    pub(super) status: TransferStatus,
    pub(super) message: String,
}
pub(super) struct UploadJob {
    pub(super) epoch: u64,
    pub(super) server_epoch: u64,
    pub(super) grant_epoch: u64,
    pub(super) write_epoch: u64,
    pub(super) server_id: Option<String>,
    pub(super) file: web_sys::File,
    pub(super) row: TransferRow,
    pub(super) session: String,
    pub(super) fingerprint: String,
    pub(super) running: bool,
    pub(super) pause: bool,
    pub(super) cancel: bool,
    pub(super) abort: Option<web_sys::AbortController>,
    pub(super) conflict: String,
}
impl UploadJob {
    fn abort_request(&mut self) {
        if let Some(controller) = self.abort.take() {
            controller.abort();
        }
    }
}
pub(super) struct QueueInner {
    pub(super) epoch: u64,
    pub(super) server_epoch: u64,
    pub(super) grant_epoch: u64,
    pub(super) write_epoch: u64,
    pub(super) jobs: Vec<Rc<RefCell<UploadJob>>>,
    pub(super) next_id: u64,
    pub(super) disposed: bool,
}
#[derive(Clone, Copy)]
pub(super) struct TransferQueue {
    pub(super) inner: StoredValue<QueueInner, LocalStorage>,
    pub(super) rows: RwSignal<Vec<TransferRow>>,
    pub(super) context: AppContext,
    pub(super) on_change: Callback<()>,
    pub(super) open: RwSignal<bool>,
}
pub(super) enum TransferEnd {
    Completed,
    Paused,
    Cancelled,
}
impl TransferQueue {
    pub(super) fn new(on_change: Callback<()>) -> Self {
        let context = app();
        let queue = Self {
            inner: StoredValue::new_local(QueueInner {
                epoch: context.session_epoch.get_untracked(),
                server_epoch: context.server_epoch.get_untracked(),
                grant_epoch: context.area_revocation_epoch_untracked(PeerArea::Files),
                write_epoch: 0,
                jobs: vec![],
                next_id: 1,
                disposed: false,
            }),
            rows: RwSignal::new(vec![]),
            context,
            on_change,
            open: RwSignal::new(false),
        };
        Effect::new(move |_| {
            let epoch = context.session_epoch.get();
            let server_epoch = context.server_epoch.get();
            let grant_epoch = context.area_revocation_epoch(PeerArea::Files);
            if queue.inner.with_value(|inner| {
                inner.epoch != epoch
                    || inner.server_epoch != server_epoch
                    || inner.grant_epoch != grant_epoch
            }) {
                queue.clear();
                queue.inner.update_value(|inner| {
                    inner.epoch = epoch;
                    inner.server_epoch = server_epoch;
                    inner.grant_epoch = grant_epoch;
                    inner.write_epoch = inner.write_epoch.wrapping_add(1);
                });
            }
            queue.publish();
        });
        Effect::new(move |_| {
            if !context.can_write_area(PeerArea::Files) {
                queue.cancel_all_for_write_loss();
                queue.publish();
            }
        });
        on_cleanup(move || {
            queue.clear();
            queue.inner.try_update_value(|inner| inner.disposed = true);
        });
        queue
    }
    pub(super) fn current(self) -> bool {
        self.inner
            .try_with_value(|inner| {
                !inner.disposed
                    && self.context.session_epoch.try_get_untracked() == Some(inner.epoch)
                    && self.context.server_epoch.try_get_untracked() == Some(inner.server_epoch)
                    && self
                        .context
                        .area_revocation_epoch_untracked(PeerArea::Files)
                        == inner.grant_epoch
                    && self.context.can_write_area_untracked(PeerArea::Files)
            })
            .unwrap_or(false)
    }
    pub(super) fn job_current(self, job: &Rc<RefCell<UploadJob>>) -> bool {
        let (job_epoch, job_server_epoch, job_grant_epoch, job_write_epoch) = {
            let j = job.borrow();
            (j.epoch, j.server_epoch, j.grant_epoch, j.write_epoch)
        };
        let current = self
            .inner
            .try_with_value(|inner| !inner.disposed && inner.write_epoch == job_write_epoch)
            .unwrap_or(false)
            && self.context.session_epoch.try_get_untracked() == Some(job_epoch)
            && self.context.server_epoch.try_get_untracked() == Some(job_server_epoch)
            && self
                .context
                .area_revocation_epoch_untracked(PeerArea::Files)
                == job_grant_epoch
            && self.context.can_write_area_untracked(PeerArea::Files);
        if !current {
            Self::cancel_stale(job);
        }
        current
    }
    fn cancel_stale(job: &Rc<RefCell<UploadJob>>) {
        let mut job = job.borrow_mut();
        job.abort_request();
        job.running = false;
        job.cancel = true;
        job.row.status = TransferStatus::Cancelled;
        job.row.message.clear();
    }
    pub(super) fn cancel_all_for_write_loss(self) {
        self.inner.try_update_value(|inner| {
            inner.write_epoch = inner.write_epoch.wrapping_add(1);
            for job in &inner.jobs {
                if !job.borrow().row.status.terminal() {
                    Self::cancel_stale(job);
                }
            }
        });
    }
    pub(super) fn job(self, id: u64) -> Option<Rc<RefCell<UploadJob>>> {
        self.inner
            .try_with_value(|inner| {
                inner
                    .jobs
                    .iter()
                    .find(|job| job.borrow().row.id == id)
                    .cloned()
            })
            .flatten()
    }
    pub(super) fn clear(self) {
        self.inner.try_update_value(|inner| {
            for job in &inner.jobs {
                Self::cancel_stale(job);
            }
            inner.jobs.clear();
        });
    }
    pub(super) fn request_signal(
        self,
        job: &Rc<RefCell<UploadJob>>,
    ) -> Result<web_sys::AbortSignal, ApiError> {
        if !self.job_current(job) {
            return Err(error("Session ended"));
        }
        let controller = web_sys::AbortController::new().map_err(js_error)?;
        let signal = controller.signal();
        let mut job = job.borrow_mut();
        job.abort_request();
        job.abort = Some(controller);
        Ok(signal)
    }
    pub(super) fn publish(self) {
        if !self
            .inner
            .try_with_value(|inner| !inner.disposed)
            .unwrap_or(false)
        {
            return;
        }
        let epoch = self.context.session_epoch.try_get_untracked();
        let server_epoch = self.context.server_epoch.try_get_untracked();
        let grant_epoch = self
            .context
            .area_revocation_epoch_untracked(PeerArea::Files);
        let can_write = self.context.can_write_area_untracked(PeerArea::Files);
        let rows: Vec<TransferRow> = self.inner.with_value(|inner| {
            let active_write_epoch = inner.write_epoch;
            inner
                .jobs
                .iter()
                .map(|job| {
                    let stale = {
                        let j = job.borrow();
                        (epoch != Some(j.epoch)
                            || server_epoch != Some(j.server_epoch)
                            || grant_epoch != j.grant_epoch
                            || active_write_epoch != j.write_epoch
                            || !can_write)
                            && !j.row.status.terminal()
                    };
                    if stale {
                        Self::cancel_stale(job);
                    }
                    job.borrow().row.clone()
                })
                .collect()
        });
        let summaries = rows
            .iter()
            .map(|row| crate::state::TransferSummary {
                id: row.id,
                path: leaf(&row.path).to_owned(),
                sent: row.sent,
                size: row.size,
                status: row.status.label().to_owned(),
                active: !row.status.terminal(),
            })
            .collect();
        self.rows.set(rows);
        let _ = self.context.transfers.try_set(summaries);
    }
    pub(super) fn add(self, files: web_sys::FileList, directory: &str, conflict: &str) {
        if !self.context.can_write_area_untracked(PeerArea::Files) {
            return;
        }
        let Some(epoch) = self.context.session_epoch.try_get_untracked() else {
            return;
        };
        let Some(server_epoch) = self.context.server_epoch.try_get_untracked() else {
            return;
        };
        let grant_epoch = self
            .context
            .area_revocation_epoch_untracked(PeerArea::Files);
        let server_id = self.context.active_server_id.get_untracked();
        let ready = self.inner.try_update_value(|inner| {
            if inner.disposed {
                return None;
            }
            if inner.epoch != epoch
                || inner.server_epoch != server_epoch
                || inner.grant_epoch != grant_epoch
            {
                for job in &inner.jobs {
                    Self::cancel_stale(job);
                }
                inner.jobs.clear();
                inner.epoch = epoch;
                inner.server_epoch = server_epoch;
                inner.grant_epoch = grant_epoch;
                inner.write_epoch = inner.write_epoch.wrapping_add(1);
            }
            Some(inner.write_epoch)
        });
        let Some(Some(write_epoch)) = ready else {
            return;
        };
        for index in 0..files.length() {
            let Some(file) = files.item(index) else {
                continue;
            };
            let path = match name_path(directory, &file.name()) {
                Ok(path) => path,
                Err(message) => {
                    self.context.toast(tt(self.context, &message), true);
                    continue;
                }
            };
            let size = file.size() as u64;
            if size > MAX_UPLOAD_BYTES {
                self.context.toast(
                    tt_with(
                        self.context,
                        "{name} exceeds the 64 GiB upload limit",
                        &[("name", &(file.name()).to_string())],
                    ),
                    true,
                );
                continue;
            }
            self.inner.update_value(|inner| {
                if inner.jobs.len() >= 1000 {
                    self.context.toast(
                        tt(
                            self.context,
                            "The transfer queue is full. Clear finished transfers first.",
                        ),
                        true,
                    );
                    return;
                }
                let id = inner.next_id;
                inner.next_id += 1;
                inner.jobs.push(Rc::new(RefCell::new(UploadJob {
                    epoch,
                    server_epoch,
                    grant_epoch,
                    write_epoch,
                    server_id: server_id.clone(),
                    file,
                    row: TransferRow {
                        id,
                        path,
                        size,
                        sent: 0,
                        rate: 0.0,
                        status: TransferStatus::Queued,
                        message: String::new(),
                    },
                    session: String::new(),
                    fingerprint: String::new(),
                    running: false,
                    pause: false,
                    cancel: false,
                    abort: None,
                    conflict: conflict.to_owned(),
                })));
            });
        }
        self.open.set(true);
        self.publish();
        self.pump();
    }
    pub(super) fn pump(self) {
        if !self.current() {
            return;
        }
        let mut launch = vec![];
        self.inner.update_value(|inner| {
            let active = inner.jobs.iter().filter(|job| job.borrow().running).count();
            for job in &inner.jobs {
                if launch.len() + active >= MAX_CONCURRENT_UPLOADS {
                    break;
                }
                let mut job = job.borrow_mut();
                if job.row.status == TransferStatus::Queued && !job.running {
                    job.running = true;
                    job.row.status = TransferStatus::Preparing;
                    launch.push(job.row.id);
                }
            }
        });
        self.publish();
        for id in launch {
            let Some(job) = self.job(id) else { continue };
            spawn_local(async move {
                let result = self.run(id).await;
                if !self.job_current(&job) {
                    Self::cancel_stale(&job);
                    self.publish();
                    return;
                }
                if let Some(job) = self.job(id) {
                    let mut job = job.borrow_mut();
                    job.running = false;
                    match result {
                        Ok(TransferEnd::Completed) => {
                            job.row.sent = job.row.size;
                            job.row.status = TransferStatus::Completed;
                            job.row.message = if job.cancel {
                                "Completed before cancellation was confirmed".into()
                            } else {
                                String::new()
                            };
                        }
                        Ok(TransferEnd::Paused) => job.row.status = TransferStatus::Paused,
                        Ok(TransferEnd::Cancelled) => job.row.status = TransferStatus::Cancelled,
                        Err(failure) => {
                            job.row.status = if failure.status == 0 {
                                TransferStatus::Uncertain
                            } else {
                                TransferStatus::Failed
                            };
                            job.row.message = failure.to_string();
                        }
                    }
                }
                self.publish();
                self.on_change.run(());
                self.pump();
            });
        }
    }
    pub(super) fn control(self, id: u64, action: &str) {
        let Some(job) = self.job(id) else {
            return;
        };
        if !self.job_current(&job) {
            Self::cancel_stale(&job);
            self.publish();
            return;
        }
        {
            let mut job = job.borrow_mut();
            match action {
                "pause" => {
                    job.pause = true;
                    job.abort_request();
                    if !job.running {
                        job.row.status = TransferStatus::Paused;
                    }
                    job.row.message = "Upload paused; resume to reconcile server progress.".into();
                }
                "resume" => {
                    if job.running || job.row.status.terminal() {
                        return;
                    }
                    job.pause = false;
                    job.cancel = false;
                    job.row.status = TransferStatus::Queued;
                    job.row.message.clear();
                }
                "cancel" => {
                    job.cancel = true;
                    job.abort_request();
                    job.pause = false;
                    job.row.status = if job.running {
                        TransferStatus::Cancelling
                    } else if job.session.is_empty() {
                        TransferStatus::Cancelled
                    } else {
                        TransferStatus::Queued
                    };
                }
                _ => return,
            }
        }
        self.publish();
        self.pump();
    }
}

fn transfer_status_tone(status: TransferStatus) -> &'static str {
    match status {
        TransferStatus::Queued | TransferStatus::Preparing | TransferStatus::Uploading => "active",
        TransferStatus::Paused | TransferStatus::Uncertain => "warn",
        TransferStatus::Failed => "bad",
        TransferStatus::Completed => "ok",
        TransferStatus::Cancelled | TransferStatus::Cancelling => "muted",
    }
}

#[component]
pub(super) fn TransferPanel(queue: TransferQueue) -> impl IntoView {
    let context = app();
    view! {
        <div class="af-transfers-host">
            <Drawer open=queue.open title="Transfer queue">
                <p class="af-fx-dr-note">
                    {move || tt(
                        context,
                        "Progress counts acknowledged bytes. Pause and cancel abort the current request immediately. Resume checks server progress; larger files resume in 4 MiB chunks.",
                    )}
                </p>
                <div class="af-fx-dr-list af-v2-scroll">
                    <For
                        each=move || queue.rows.get()
                        key=|row| (
                            row.id,
                            row.sent,
                            row.status.label(),
                            row.message.clone(),
                            row.path.clone(),
                        )
                        children=move |row| {
                            let id = row.id;
                            let percent = if row.size == 0 {
                                if row.status == TransferStatus::Completed { 100.0 } else { 0.0 }
                            } else {
                                row.sent as f64 / row.size as f64 * 100.0
                            };
                            let menu_name = row.path.clone();
                            let status_tone = transfer_status_tone(row.status);
                            let meter_tone = match row.status {
                                TransferStatus::Paused | TransferStatus::Uncertain => Some("warn"),
                                _ => None,
                            };
                            let show_meter = !row.status.terminal()
                                && row.status != TransferStatus::Failed;
                            let can_pause = matches!(
                                row.status,
                                TransferStatus::Queued
                                    | TransferStatus::Preparing
                                    | TransferStatus::Uploading
                            );
                            let can_resume = matches!(
                                row.status,
                                TransferStatus::Paused
                                    | TransferStatus::Failed
                                    | TransferStatus::Uncertain
                            );
                            let has_actions = can_pause || can_resume || !row.status.terminal();
                            // Cancel is the only destructive action. It goes in the overflow menu
                            // only while Pause or Resume (not Retry) is shown; next to Retry and on
                            // Cancelling rows it stays a standalone button.
                            let cancel_button = move |class: &'static str| {
                                view! {
                                    <button
                                        type="button"
                                        class=class
                                        data-tone="danger"
                                        disabled=move || !context.can_write_area(PeerArea::Files)
                                        title=move || {
                                            context
                                                .area_block_reason(PeerArea::Files, true)
                                                .unwrap_or_default()
                                        }
                                        on:click=move |_| queue.control(id, "cancel")
                                    >
                                        {move || tt(context, "Cancel")}
                                    </button>
                                }
                            };
                            let is_completed = row.status == TransferStatus::Completed;
                            let row_size = row.size;
                            let row_sent = row.sent;
                            let row_rate = row.rate;
                            let row_status = row.status;
                            let has_message = !row.message.is_empty();
                            let row_message = row.message;
                            view! {
                                <div class="af-fx-xr">
                                    <p class="af-fx-xr-path">{row.path}</p>
                                    <p class="af-fx-xr-meta">
                                        <span class="af-fx-xr-st" data-tone=status_tone>
                                            {move || tt(context, row_status.label())}
                                        </span>
                                        <span class="af-fx-num">
                                            {move || {
                                                if is_completed {
                                                    bytes(row_size)
                                                } else {
                                                    tt_with(
                                                        context,
                                                        "{pct}% · {sent} / {total} · {rate}/s",
                                                        &[
                                                            ("pct", &format!("{:.1}", percent)),
                                                            ("sent", &bytes(row_sent)),
                                                            ("total", &bytes(row_size)),
                                                            ("rate", &bytes(row_rate as u64)),
                                                        ],
                                                    )
                                                }
                                            }}
                                        </span>
                                    </p>
                                    {show_meter.then(|| {
                                        view! {
                                            <progress
                                                max="100"
                                                value=percent
                                                class="af-fx-meter af-fx-xr-meter"
                                                data-tone=meter_tone
                                                aria-label=move || tt(context, "Acknowledged upload progress")
                                            />
                                        }
                                    })}
                                    {has_message.then(|| {
                                        view! {
                                            <p role="status" class="af-fx-xr-msg">
                                                {move || tt(context, &row_message)}
                                            </p>
                                        }
                                    })}
                                    {has_actions.then(|| {
                                        view! {
                                            <div class="af-fx-xr-acts">
                                                {can_pause.then(|| {
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class="af-v2-btn af-v2-btn--sm"
                                                            disabled=move || !context.can_write_area(PeerArea::Files)
                                                            title=move || {
                                                                context
                                                                    .area_block_reason(PeerArea::Files, true)
                                                                    .unwrap_or_default()
                                                            }
                                                            on:click=move |_| queue.control(id, "pause")
                                                        >
                                                            <FxIcon name=FxIconName::Pause />
                                                            {move || tt(context, "Pause")}
                                                        </button>
                                                    }
                                                })}
                                                {can_resume.then(|| {
                                                    let is_paused = row_status == TransferStatus::Paused;
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class="af-v2-btn af-v2-btn--sm"
                                                            data-tone="accent"
                                                            disabled=move || !context.can_write_area(PeerArea::Files)
                                                            title=move || {
                                                                context
                                                                    .area_block_reason(PeerArea::Files, true)
                                                                    .unwrap_or_default()
                                                            }
                                                            on:click=move |_| queue.control(id, "resume")
                                                        >
                                                            {if is_paused {
                                                                view! { <FxIcon name=FxIconName::Play /> }.into_any()
                                                            } else {
                                                                view! { <af_web_ui::Icon name=af_web_ui::IconName::RefreshCw /> }.into_any()
                                                            }}
                                                            {move || tt(
                                                                context,
                                                                if is_paused {
                                                                    "Resume"
                                                                } else {
                                                                    "Retry / reconcile"
                                                                },
                                                            )}
                                                        </button>
                                                    }
                                                })}
                                                {(!row_status.terminal()).then(|| {
                                                    let cancel_in_menu =
                                                        can_pause || row_status == TransferStatus::Paused;
                                                    if cancel_in_menu {
                                                        view! {
                                                            <ActionMenu
                                                                label=Signal::derive(move || {
                                                                    tt_with(context, "More actions for {name}", &[("name", &menu_name)])
                                                                })
                                                                icon_trigger=true
                                                            >
                                                                {cancel_button("af-v2-btn")}
                                                            </ActionMenu>
                                                        }
                                                        .into_any()
                                                    } else {
                                                        cancel_button("af-v2-btn af-v2-btn--sm").into_any()
                                                    }
                                                })}
                                            </div>
                                        }
                                    })}
                                </div>
                            }
                        }
                    />
                    <Show when=move || queue.rows.with(Vec::is_empty)>
                        <EmptyState
                            title="No transfers"
                            description="Choose files or drop them into the workspace."
                        />
                    </Show>
                </div>
                <div class="af-fx-dr-foot">
                    <span>
                        {move || {
                            tt_with(
                                context,
                                "{count} uploads at a time · up to {max} per file",
                                &[
                                    ("count", &MAX_CONCURRENT_UPLOADS.to_string()),
                                    ("max", &format_upload_limit(MAX_UPLOAD_BYTES)),
                                ],
                            )
                        }}
                    </span>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        on:click=move |_| {
                            queue
                                .inner
                                .update_value(|inner| {
                                    inner.jobs.retain(|job| {
                                        let mut job = job.borrow_mut();
                                        if job.row.status.terminal() {
                                            job.abort_request();
                                            false
                                        } else {
                                            true
                                        }
                                    })
                                });
                            queue.publish();
                        }
                    >
                        {move || tt(context, "Clear finished")}
                    </button>
                </div>
            </Drawer>
        </div>
    }
}

#[cfg(test)]
mod transfer_limit_tests {
    use super::*;

    #[test]
    fn transfer_footnote_constants_derive_from_queue_limits() {
        assert_eq!(MAX_CONCURRENT_UPLOADS, 3);
        assert_eq!(format_upload_limit(MAX_UPLOAD_BYTES), "64 GiB");
        assert_eq!(format_upload_limit(50 * 1024 * 1024), "50.0 MiB");
    }
}
