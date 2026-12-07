//! Snapshot-scoped history filters, pagination, and CSV/JSON exports.
use super::analytics::HistoryAnalytics;
use super::common::*;
use super::types::*;
use crate::state::{app, run_resource_read, worker_pool, ApiResource, PeerArea, ResourceReads};
use crate::tabs::contracts;
use crate::tabs::l10n::{tt, tt_with, DataGrid};
use af_web_core::api::ApiClient;
use af_web_core::worker::{WorkerRequest, WorkerResponse};
use af_web_ui::{GridColumn, Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
use std::collections::BTreeMap;
use wasm_bindgen_futures::spawn_local;

fn format_history_count(value: Option<f64>, locale: &str) -> String {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| format_library_count(v.round() as u64, locale))
        .unwrap_or_else(|| af_web_core::i18n::translate(locale, "Unrecorded"))
}

/// r6 R4.14: the History header's counts sentence. Equal figures are named once ("1,284
/// records, all confirmed plays" rather than "1,284 matching / 1,284 available · 1,284
/// confirmed plays"); every figure is still stated. Unrecorded figures never compare equal, and
/// neither do zeros, so an empty result never reads "all confirmed plays".
fn history_counts_key(
    matching: Option<f64>,
    available: Option<f64>,
    confirmed: Option<f64>,
) -> &'static str {
    let same = |a: Option<f64>, b: Option<f64>| matches!((a, b), (Some(a), Some(b)) if a.is_finite() && a.round() > 0.0 && a.round() == b.round());
    match (same(matching, available), same(confirmed, matching)) {
        (true, true) => {
            "{available} records, all confirmed plays · {watch_time} watch time · {undated} undated"
        }
        (true, false) => {
            "{available} records · {confirmed} confirmed plays · {watch_time} watch time · {undated} undated"
        }
        (false, true) => {
            "{matching} matching (all confirmed plays) / {available} available · {watch_time} watch time · {undated} undated"
        }
        (false, false) => {
            "{matching} matching / {available} available · {confirmed} confirmed plays · {watch_time} watch time · {undated} undated"
        }
    }
}

fn format_history_permission_scope(locale: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "admin_all" | "admin" | "administrative" => {
            af_web_core::i18n::translate(locale, "All viewers")
        }
        "linked_user" | "linked" | "self" => af_web_core::i18n::translate(locale, "Linked viewer"),
        _ => {
            let translated = af_web_core::i18n::translate(locale, trimmed);
            if translated == trimmed {
                af_web_core::format::humanize_identifier(trimmed)
            } else {
                translated
            }
        }
    }
}

fn format_history_date_semantics(locale: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "utc" => af_web_core::i18n::translate(locale, "UTC"),
        "local" => af_web_core::i18n::translate(locale, "Local time"),
        _ => {
            let translated = af_web_core::i18n::translate(locale, trimmed);
            if translated == trimmed {
                af_web_core::format::humanize_identifier(trimmed)
            } else {
                translated
            }
        }
    }
}

/// `text` with its spaces made no-break, so a short footer segment wraps as one
/// unit instead of leaving a word alone on the next line.
fn keep_together(text: &str) -> String {
    text.replace(' ', "\u{a0}")
}

/// The " · " separated facts of a sentence such as the History counts or the footer's
/// "As of … · expires … · …" line, in order. A text without the separator is one segment.
fn middot_segments(text: &str) -> Vec<&str> {
    text.split(" · ").collect()
}

/// r8 R4.5 [S7-7, P7-3]: each fact in its own `span.af-st-seg` (input.css keeps a segment
/// together), joined by the same " · " text, so a line breaks only between facts and the
/// element's text is unchanged.
fn segmented(text: String) -> impl IntoView {
    middot_segments(&text)
        .into_iter()
        .enumerate()
        .map(|(index, segment)| {
            let segment = segment.to_owned();
            view! {
                {(index > 0).then_some(" · ")}
                <span class="af-st-seg">{segment}</span>
            }
        })
        .collect_view()
}

/// A History action label split at its first " · ": the action ("Export CSV") and its scope
/// with the separator (" · all matches"). A label without a scope has none.
fn action_scope_parts(label: &str) -> (String, Option<String>) {
    match label.split_once(" · ") {
        Some((action, scope)) => (action.to_owned(), Some(format!(" · {scope}"))),
        None => (label.to_owned(), None),
    }
}

/// Maps a raw `itemType` enum value onto the existing localized catalog label.
pub(super) fn localize_history_item_type(locale: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let key = match trimmed.to_ascii_lowercase().as_str() {
        "movie" | "movies" => Some("Movie"),
        "episode" | "episodes" => Some("Episode"),
        "audio" | "track" => Some("Audio"),
        "video" => Some("Video"),
        "series" => Some("Series"),
        "unknown" => Some("Unknown"),
        _ => None,
    };
    if let Some(key) = key {
        return af_web_core::i18n::translate(locale, key);
    }
    let translated = af_web_core::i18n::translate(locale, trimmed);
    if translated == trimmed {
        af_web_core::format::humanize_identifier(trimmed)
    } else {
        translated
    }
}

/// Maps a raw `playMethod` enum value onto the existing localized catalog label
/// while keeping the raw enum in `playMethod` for `data-grid-raw` chip tones.
pub(super) fn localize_history_play_method(locale: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let key = match super::live::play_method_token(trimmed) {
        "direct-play" => Some("Direct Play"),
        "direct-stream" => Some("Direct Stream"),
        "transcode" => Some("Transcode"),
        _ => None,
    };
    if let Some(key) = key {
        return af_web_core::i18n::translate(locale, key);
    }
    let translated = af_web_core::i18n::translate(locale, trimmed);
    if translated == trimmed {
        af_web_core::format::humanize_identifier(trimmed)
    } else {
        translated
    }
}

const DISPLAY_ITEM_TYPE_KEY: &str = "_itemTypeDisplay";
const DISPLAY_PLAY_METHOD_KEY: &str = "_playMethodDisplay";

fn localize_history_grid_rows(rows: Vec<Value>, locale: &str) -> Vec<Value> {
    rows.into_iter()
        .map(|mut row| {
            if let Some(obj) = row.as_object_mut() {
                let raw_type = obj
                    .get("itemType")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let type_display = localize_history_item_type(locale, raw_type);
                let raw_method = obj
                    .get("playMethod")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let method_display = localize_history_play_method(locale, raw_method);
                if !type_display.is_empty() {
                    obj.insert(DISPLAY_ITEM_TYPE_KEY.into(), Value::String(type_display));
                }
                if !method_display.is_empty() {
                    obj.insert(
                        DISPLAY_PLAY_METHOD_KEY.into(),
                        Value::String(method_display),
                    );
                }
            }
            row
        })
        .collect()
}

fn strip_synthetic_display_fields(mut row: Value) -> Value {
    if let Some(obj) = row.as_object_mut() {
        obj.remove(DISPLAY_ITEM_TYPE_KEY);
        obj.remove(DISPLAY_PLAY_METHOD_KEY);
    }
    row
}

/// The label as one span, the scope in `span.af-st-btn-scope` (with the
/// `" · "` separator in `span.af-st-btn-scope-sep` so phones can hide only the
/// separator and stack the scope as a second line while keeping the full
/// accessible name intact).
fn action_label(label: String) -> impl IntoView {
    let (action, scope) = action_scope_parts(&label);
    view! {
        <span>
            {action}
            {scope.map(|scope| {
                if let Some(rest) = scope.strip_prefix(" · ") {
                    let rest = rest.to_owned();
                    view! {
                        <span class="af-st-btn-scope">
                            <span class="af-st-btn-scope-sep">{" · "}</span>
                            <span class="af-st-btn-scope-text">{rest}</span>
                        </span>
                    }
                    .into_any()
                } else {
                    view! { <span class="af-st-btn-scope">{scope}</span> }.into_any()
                }
            })}
        </span>
    }
}

fn history_date_param(value: &str) -> String {
    // Date inputs have no time or offset; the API requires RFC3339 bounds.
    if value.len() == 10
        && value.as_bytes().get(4) == Some(&b'-')
        && value.as_bytes().get(7) == Some(&b'-')
    {
        format!("{value}T00:00:00Z")
    } else {
        value.to_string()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HistoryQuery {
    pub(super) fields: BTreeMap<String, String>,
    pub(super) cursor: String,
    pub(super) snapshot: String,
    pub(super) previous: Vec<String>,
}
impl HistoryQuery {
    pub(super) fn new() -> Self {
        Self {
            fields: BTreeMap::from([
                ("window".into(), "all".into()),
                ("timezone".into(), "UTC".into()),
                ("sort".into(), "startedDesc".into()),
                ("pageSize".into(), "50".into()),
            ]),
            cursor: String::new(),
            snapshot: String::new(),
            previous: vec![],
        }
    }
    pub(super) fn reset(&mut self) {
        self.cursor.clear();
        self.snapshot.clear();
        self.previous.clear();
    }
    pub(super) fn edit(&mut self, key: &str, value: String) {
        self.fields.insert(key.into(), value);
        self.reset();
    }
    pub(super) fn params(&self, snapshot: Option<&str>, include_cursor: bool) -> String {
        let parameters = web_sys::UrlSearchParams::new().expect("valid URL search parameters");
        for (key, value) in &self.fields {
            if value.is_empty() || value == "all" && key != "window" {
                continue;
            }
            if matches!(key.as_str(), "from" | "until")
                && self.fields.get("window").is_none_or(|w| w != "custom")
            {
                continue;
            }
            if matches!(key.as_str(), "from" | "until") {
                parameters.set(key, &history_date_param(value));
            } else {
                parameters.set(key, value);
            }
        }
        if include_cursor && !self.cursor.is_empty() {
            parameters.set("cursor", &self.cursor);
        }
        let snapshot = snapshot.unwrap_or(&self.snapshot);
        // A page cursor already carries the snapshot; the API rejects both.
        if !snapshot.is_empty() && !(include_cursor && !self.cursor.is_empty()) {
            parameters.set("snapshot", snapshot);
        }
        parameters.to_string().as_string().unwrap_or_default()
    }
}

#[derive(Clone)]
struct CommittedHistory {
    query: HistoryQuery,
    revision: u64,
    epoch: u64,
    server_epoch: u64,
    page: HistoryPage,
}

impl CommittedHistory {
    fn matches(&self, query: &HistoryQuery, revision: u64, epoch: u64, server_epoch: u64) -> bool {
        &self.query == query
            && self.revision == revision
            && self.epoch == epoch
            && self.server_epoch == server_epoch
    }

    fn same_export_scope(&self, origin: &Self) -> bool {
        self.matches(
            &origin.query,
            origin.revision,
            origin.epoch,
            origin.server_epoch,
        ) && self.page.scope.snapshot_token == origin.page.scope.snapshot_token
    }
}

enum HistoryExportError {
    SnapshotConflict,
    Other(String),
}

impl From<String> for HistoryExportError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

// The snapshot in a history response belongs to the query that produced it.
// Commit both together; the current filter signal may change before an API
// effect observes it and sets loading, or while an older request is in flight.
fn use_history(query: RwSignal<HistoryQuery>) -> ApiResource<Option<CommittedHistory>> {
    let context = app();
    let resource = ApiResource {
        data: RwSignal::new(None::<CommittedHistory>),
        loading: RwSignal::new(false),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let generation = RwSignal::new(0u64);
    let reads = StoredValue::new_local(ResourceReads::default());
    on_cleanup(move || reads.update_value(|reads| reads.cancel()));
    let last_epoch = StoredValue::new(context.session_epoch.get_untracked());
    let last_server_epoch = StoredValue::new(context.server_epoch.get_untracked());
    Effect::new(move |_| {
        let epoch = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        let can_read = context.can_read_area(PeerArea::Services);
        let grant_epoch = context.area_revocation_epoch(PeerArea::Services);
        if last_epoch.get_value() != epoch || last_server_epoch.get_value() != server_epoch {
            resource.data.set(None);
            resource.error.set(None);
            last_epoch.set_value(epoch);
            last_server_epoch.set_value(server_epoch);
        }
        let requested_query = query.get();
        let revision = resource.revision.get();
        generation.update(|g| *g += 1);
        let ticket = generation.get_untracked();
        if !can_read {
            reads.update_value(|reads| reads.cancel());
            resource.data.set(None);
            resource.error.set(None);
            resource.loading.set(false);
            return;
        }
        let path = format!(
            "/api/v1/auth/streaming/history?{}",
            requested_query.params(None, true)
        );
        resource.loading.set(true);
        let Some(job) = reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let work = async {
                if generation.try_get_untracked() != Some(ticket)
                    || query.try_get_untracked().as_ref() != Some(&requested_query)
                    || resource.revision.try_get_untracked() != Some(revision)
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                    || context.area_revocation_epoch_untracked(PeerArea::Services) != grant_epoch
                    || !context.can_read_area_untracked(PeerArea::Services)
                {
                    return None;
                }
                Some(ApiClient.get_typed::<Value>(&path).await)
            };
            let Some(Some(result)) = run_resource_read(job, work).await else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || query.try_get_untracked().as_ref() != Some(&requested_query)
                || resource.revision.try_get_untracked() != Some(revision)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Services) != grant_epoch
                || !context.can_read_area_untracked(PeerArea::Services)
            {
                return;
            }
            match result {
                Ok(data) => {
                    resource.data.set(Some(CommittedHistory {
                        query: requested_query,
                        revision,
                        epoch,
                        server_epoch,
                        page: contracts::decode::<HistoryPage>(&data),
                    }));
                    resource.error.set(None);
                }
                Err(error)
                    if matches!(
                        error.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) =>
                {
                    return;
                }
                Err(error) => resource.error.set(Some(error)),
            }
            resource.loading.set(false);
        });
    });
    resource
}

#[component]
fn HistoryField(
    query: RwSignal<HistoryQuery>,
    field: &'static str,
    label: &'static str,
    #[prop(default = "text")] kind: &'static str,
) -> impl IntoView {
    let context = app();
    view! {
        <label class="af-v2-field min-w-0">
            <span>{move || tt(context, label)}</span>
            <input
                class="af-v2-input min-w-0"
                type=kind
                prop:value=move || query.with(|q| q.fields.get(field).cloned().unwrap_or_default())
                on:change=move |e| query.update(|q| q.edit(field, event_target_value(&e)))
            />
        </label>
    }
}
#[component]
fn HistorySelect(
    query: RwSignal<HistoryQuery>,
    field: &'static str,
    label: &'static str,
    options: Vec<(&'static str, &'static str)>,
) -> impl IntoView {
    let context = app();
    view! {
        <label class="af-v2-field min-w-0">
            <span>{move || tt(context, label)}</span>
            <select
                class="af-v2-input af-v2-select"
                prop:value=move || query.with(|q| q.fields.get(field).cloned().unwrap_or_default())
                on:change=move |e| query.update(|q| q.edit(field, event_target_value(&e)))
            >
                {options
                    .into_iter()
                    .map(|(id, label)| {
                        view! { <option value=id>{move || tt(context, label)}</option> }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}
#[component]
fn HistoryToolbarSelect(
    query: RwSignal<HistoryQuery>,
    field: &'static str,
    label: &'static str,
    options: Vec<(&'static str, &'static str)>,
) -> impl IntoView {
    let context = app();
    view! {
        <label class="af-v2-select--inline af-st-filter-select">
            <span class="af-v2-select-label">{move || tt(context, label)}</span>
            <select
                class="af-v2-select"
                prop:value=move || query.with(|q| q.fields.get(field).cloned().unwrap_or_default())
                on:change=move |e| query.update(|q| q.edit(field, event_target_value(&e)))
            >
                {options
                    .into_iter()
                    .map(|(id, label)| {
                        view! { <option value=id>{move || tt(context, label)}</option> }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}

#[component]
pub(super) fn CanonicalHistory(on_inspect: Callback<Value>) -> impl IntoView {
    let context = app();
    let query = RwSignal::new(HistoryQuery::new());
    let history = use_history(query);
    let export_busy = RwSignal::new(false);
    // The caller signal remains connected to RawResponse while blob() consumes
    // the body, so disposing this view stops an unfinished CSV transfer.
    let export_abort = StoredValue::new_local(web_sys::AbortController::new().ok());
    on_cleanup(move || {
        export_abort.with_value(|controller| {
            if let Some(controller) = controller {
                controller.abort();
            }
        });
    });
    let snapshot_invalid = RwSignal::new(false);
    let last_view_epochs = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
    ));
    Effect::new(move |_| {
        let next_epochs = (context.session_epoch.get(), context.server_epoch.get());
        if last_view_epochs.get_value() == next_epochs {
            return;
        }
        last_view_epochs.set_value(next_epochs);
        export_abort.update_value(|controller| {
            if let Some(old) = controller.take() {
                old.abort();
            }
            *controller = web_sys::AbortController::new().ok();
        });
        export_busy.set(false);
        snapshot_invalid.set(false);
        query.set(HistoryQuery::new());
    });
    let committed = Signal::derive(move || {
        let current_query = query.get();
        let revision = history.revision.get();
        let epoch = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        if snapshot_invalid.get() || history.loading.get() || history.error.with(Option::is_some) {
            None
        } else {
            history.data.with(|data| {
                data.as_ref()
                    .filter(|data| data.matches(&current_query, revision, epoch, server_epoch))
                    .cloned()
            })
        }
    });
    let page = Signal::derive(move || {
        committed.with(|data| {
            data.as_ref()
                .map(|data| data.page.clone())
                .unwrap_or_default()
        })
    });
    let rows = Signal::derive(move || {
        page.get()
            .items
            .into_iter()
            .filter_map(|record| serde_json::to_value(record).ok())
            .collect::<Vec<_>>()
    });
    let grid_rows = Signal::derive(move || {
        let locale = crate::tabs::l10n::locale(context);
        localize_history_grid_rows(rows.get(), &locale)
    });
    let inspect_row = Callback::new(move |row: Value| {
        on_inspect.run(strip_synthetic_display_fields(row));
    });
    let revision = RwSignal::new(context.history_revision.get_untracked());
    Effect::new(move |_| {
        let next = context.history_revision.get();
        if next != revision.get_untracked() {
            revision.set(next);
            query.update(HistoryQuery::reset);
            history.refresh();
        }
    });
    let export = Callback::new(move |format: String| {
        if export_busy.get_untracked()
            || history.loading.get_untracked()
            || history.error.with_untracked(Option::is_some)
            || snapshot_invalid.get_untracked()
        {
            return;
        }
        let Some(origin) = committed.get_untracked() else {
            return;
        };
        let snapshot = origin.page.scope.snapshot_token.clone();
        if snapshot.is_empty() {
            context.toast(
                tt(context, "Load a valid history snapshot before exporting."),
                true,
            );
            return;
        }
        let rows = rows.get_untracked();
        let history_revision = context.history_revision.get_untracked();
        if revision.get_untracked() != history_revision {
            return;
        }
        let signal = export_abort
            .with_value(|controller| controller.as_ref().map(web_sys::AbortController::signal));
        if format == "canonical-csv" && signal.is_none() {
            context.toast(tt(context, "Could not start CSV export."), true);
            return;
        }
        export_busy.set(true);
        spawn_local(async move {
            // A pending export may outlive this history view, account session,
            // or selected server. Never download or toast across server/session boundaries.
            let is_alive = || {
                export_busy.try_get_untracked().is_some()
                    && context.session_epoch.try_get_untracked() == Some(origin.epoch)
                    && context.server_epoch.try_get_untracked() == Some(origin.server_epoch)
            };
            let result: Result<(), HistoryExportError> = async {
                if format == "canonical-csv" {
                    let path = format!(
                        "/api/v1/auth/streaming/history/export?{}",
                        origin.query.params(Some(&snapshot), false)
                    );
                    let response = ApiClient
                        .fetch_raw_body_with_signal(
                            &path,
                            "GET",
                            None,
                            None,
                            &[("Accept", "text/csv")],
                            signal.as_ref(),
                        )
                        .await
                        .map_err(|error| error.message)?;
                    if !is_alive() {
                        return Ok(());
                    }
                    if !response.ok() {
                        return Err(if response.status() == 409 {
                            HistoryExportError::SnapshotConflict
                        } else {
                            HistoryExportError::Other(tt_with(
                                context,
                                "CSV export failed (HTTP {status}).",
                                &[("status", &response.status().to_string())],
                            ))
                        });
                    }
                    let blob = response.blob().await.map_err(|error| error.message)?;
                    if !is_alive() {
                        return Ok(());
                    }
                    if blob.size() > 128.0 * 1024.0 * 1024.0 {
                        return Err("CSV exceeds 128 MiB; narrow the history filters."
                            .to_string()
                            .into());
                    }
                    download_blob(&blob, "aetherflow-streaming-history.csv")
                        .map_err(HistoryExportError::from)
                } else {
                    let rows = rows
                        .into_iter()
                        .filter_map(|row| {
                            row.as_object().map(|object| {
                                object
                                    .iter()
                                    .map(|(key, value)| (key.clone(), value.clone()))
                                    .collect::<BTreeMap<_, _>>()
                            })
                        })
                        .collect();
                    let response = worker_pool()
                        .execute(WorkerRequest::BuildExportPayload { rows, format })
                        .await;
                    if !is_alive() {
                        return Ok(());
                    }
                    match response {
                        WorkerResponse::Export {
                            content,
                            mime,
                            extension,
                        } => download_text(
                            &content,
                            &mime,
                            &format!("aetherflow-history-page.{extension}"),
                        )
                        .map_err(HistoryExportError::from),
                        WorkerResponse::Error { message } => Err(message.into()),
                        _ => Err("Unexpected export worker response".to_string().into()),
                    }
                }
            }
            .await;
            if !is_alive() {
                return;
            }
            // A failure is relevant only to the still-committed request. In
            // particular, an old 409 must not invalidate a newer snapshot.
            if let Err(error) = result {
                if context.history_revision.try_get_untracked() == Some(history_revision)
                    && revision.try_get_untracked() == Some(history_revision)
                    && committed
                        .try_get_untracked()
                        .flatten()
                        .is_some_and(|current| current.same_export_scope(&origin))
                {
                    let message = match error {
                        HistoryExportError::SnapshotConflict => {
                            snapshot_invalid.set(true);
                            "History snapshot expired or changed. Restart from page one before exporting.".to_string()
                        }
                        HistoryExportError::Other(message) => message,
                    };
                    context.toast(tt(context, &message), true);
                }
            }
            export_busy.set(false);
        });
    });
    view! {
        <section class="af-section af-st-history min-w-0 max-w-full">
            <div class="af-st-history-stack">
                <div class="af-v2-section-head">
                    <div class="af-st-history-title-group">
                        <h2>{move || tt(context, "Playback history")}</h2>
                        // Counts appear once the archive has reported at least one of them; an
                        // empty archive shows the table's own empty state instead of a row of
                        // "Unrecorded".
                        {move || {
                            let counts = page.get().counts;
                            let reported = counts.matching_records.is_some()
                                || counts.available_records.is_some()
                                || counts.confirmed_plays.is_some()
                                || counts.watch_time_secs.is_some()
                                || counts.undated_records.is_some();
                            reported.then(|| {
                                let locale = crate::tabs::l10n::locale(context);
                                // r6 R4.14: one sentence that names each distinct figure once.
                                let key = history_counts_key(
                                    counts.matching_records,
                                    counts.available_records,
                                    counts.confirmed_plays,
                                );
                                view! {
                                    <span class="af-v2-meta af-st-history-counts tabular-nums">
                                        {segmented(tt_with(
                                            context,
                                            key,
                                            &[
                                                ("matching", &format_history_count(counts.matching_records, &locale)),
                                                ("available", &format_history_count(counts.available_records, &locale)),
                                                ("confirmed", &format_history_count(counts.confirmed_plays, &locale)),
                                                ("watch_time", &duration(&locale, counts.watch_time_secs)),
                                                ("undated", &format_history_count(counts.undated_records, &locale)),
                                            ],
                                        ))}
                                    </span>
                                }
                            })
                        }}
                    </div>
                    <div class="af-v2-tools">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            data-variant="ghost"
                            disabled=move || history.loading.get()
                            on:click=move |_| {
                                query.update(HistoryQuery::reset);
                                history.refresh();
                                snapshot_invalid.set(false);
                            }
                        >
                            <Icon name=IconName::RefreshCw />
                            {move || tt(context, "New snapshot")}
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            disabled=move || {
                                snapshot_invalid.get()
                                    || export_busy.get()
                                    || history.loading.get()
                                    || history.error.with(Option::is_some)
                            }
                            on:click=move |_| export.run("canonical-csv".into())
                        >
                            <Icon name=IconName::Download />
                            {move || action_label(tt(context, "Export CSV · all matches"))}
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            disabled=move || {
                                snapshot_invalid.get()
                                    || export_busy.get()
                                    || history.loading.get()
                                    || history.error.with(Option::is_some)
                            }
                            on:click=move |_| export.run("json".into())
                        >
                            <Icon name=IconName::Download />
                            {move || action_label(tt(context, "Export JSON · this page"))}
                        </button>
                    </div>
                </div>
                // r5 R4.3: one wrapping flow (input.css `.af-st-history-filters`): Search,
                // Date window, Server provider, Media type, then the "Advanced archive
                // filters" summary; the custom range, the note and the open panel each take a
                // full row below.
                <div class="af-st-history-filters">
                    <div class="af-v2-toolbar af-st-history-toolbar">
                        <label class="af-v2-input-wrap af-st-history-search">
                            <span class="sr-only">
                                {move || tt(context, "Search entire archive (literal)")}
                            </span>
                            <Icon name=IconName::Search />
                            <input
                                type="text"
                                placeholder=move || tt(context, "Search entire archive (literal)")
                                prop:value=move || {
                                    query.with(|q| q.fields.get("search").cloned().unwrap_or_default())
                                }
                                on:change=move |e| {
                                    query.update(|q| q.edit("search", event_target_value(&e)))
                                }
                            />
                        </label>
                        <HistoryToolbarSelect
                            query
                            field="window"
                            label="Date window"
                            options=vec![
                                ("all", "All time"),
                                ("7d", "7 days"),
                                ("30d", "30 days"),
                                ("90d", "90 days"),
                                ("365d", "365 days"),
                                ("today", "Today"),
                                ("month", "This month"),
                                ("year", "This year"),
                                ("custom", "Custom range"),
                            ]
                        />
                        <HistoryToolbarSelect
                            query
                            field="provider"
                            label="Server provider"
                            options=vec![
                                ("", "All"),
                                ("jellyfin", "Jellyfin"),
                                ("emby", "Emby"),
                            ]
                        />
                        <HistoryToolbarSelect
                            query
                            field="mediaType"
                            label="Media type"
                            options=vec![
                                ("", "All media"),
                                ("Movie", "Movie"),
                                ("Episode", "Episode"),
                                ("Audio", "Audio"),
                                ("Video", "Video"),
                                ("Unknown", "Unknown"),
                            ]
                        />
                    </div>
                    <details class="af-v2-disclosure af-st-history-advanced">
                        // r7 R4.7 [S7]: the page's disclosure affordance, a leading chevron
                        // that points right when closed and down when open.
                        <summary class="af-disclosure af-st-advanced-summary">
                            <Icon name=IconName::ChevronDown class="af-st-chev" />
                            <span>{move || tt(context, "Advanced archive filters")}</span>
                        </summary>
                        <div class="af-v2-panel af-v2-panel--pad af-st-advanced-panel">
                            // r7 R4.4 [F3, S9]: on phones the filter note moves in here, so the
                            // grid starts higher; input.css shows this copy only under 640px and
                            // hides the one after the filters there.
                            <p class="af-v2-hint af-st-advanced-note">
                                {move || tt(
                                    context,
                                    "Pagination and analytics stay on the active snapshot until you start a new one.",
                                )}
                            </p>
                            <div class="af-st-advanced-grid">
                                <HistoryField query field="userId" label="Provider user ID" />
                                <HistoryField query field="serverId" label="Server identity ID" />
                                <HistoryField query field="libraryId" label="Library ID" />
                                <HistoryField query field="genre" label="Genre" />
                                <HistoryField query field="timezone" label="IANA timezone" />
                                <HistoryField query field="client" label="Client" />
                                <HistoryField query field="device" label="Device" />
                                <HistoryField query field="itemId" label="Item ID" />
                                <HistorySelect
                                    query
                                    field="playMethod"
                                    label="Play method"
                                    options=vec![
                                        ("", "All"),
                                        ("DirectPlay", "Direct Play"),
                                        ("DirectStream", "Direct Stream"),
                                        ("Transcode", "Transcode"),
                                    ]
                                />
                                <HistorySelect
                                    query
                                    field="provenance"
                                    label="Evidence provenance"
                                    options=vec![
                                        ("", "All"),
                                        ("observed_session", "Observed session"),
                                        ("imported_event", "Imported event"),
                                        ("item_summary", "Item summary"),
                                        ("legacy_unverified", "Unverified legacy"),
                                    ]
                                />
                                <HistorySelect
                                    query
                                    field="sort"
                                    label="Date ordering"
                                    options=vec![
                                        ("startedDesc", "Newest first"),
                                        ("startedAsc", "Oldest first"),
                                    ]
                                />
                                <HistorySelect
                                    query
                                    field="pageSize"
                                    label="Page size"
                                    options=vec![("25", "25"), ("50", "50"), ("100", "100"), ("200", "200")]
                                />
                            </div>
                            <Show when=move || context.is_admin()>
                                <label class="af-st-check-row af-st-advanced-check">
                                    <input
                                        type="checkbox"
                                        class="af-v2-check"
                                        prop:checked=move || {
                                            query.with(|q| {
                                                q.fields
                                                    .get("includeExcluded")
                                                    .is_some_and(|v| v == "true")
                                            })
                                        }
                                        on:change=move |e| {
                                            query.update(|q| {
                                                q.edit(
                                                    "includeExcluded",
                                                    event_target_checked(&e).to_string(),
                                                )
                                            })
                                        }
                                    />
                                    <span>{move || tt(context, "Include policy-excluded evidence")}</span>
                                </label>
                            </Show>
                        </div>
                    </details>
                    // r6 R4.3: DOM order is reading and Tab order: the controls and the
                    // "Advanced archive filters" summary, its open panel, the From/Until
                    // row the Date window produced (r5 R4.10), then the note. input.css
                    // draws them in this same order, with no `order`.
                    <Show when=move || {
                        query.with(|q| q.fields.get("window").is_some_and(|w| w == "custom"))
                    }>
                        <div class="af-v2-panel af-v2-panel--pad af-st-custom-range">
                            <HistoryField query field="from" label="From (inclusive, UTC)" kind="date" />
                            <HistoryField query field="until" label="Until (exclusive, UTC)" kind="date" />
                        </div>
                    </Show>
                    // r5 R4.5: the filter and snapshot note sits with the filters it
                    // describes, not in the table footer.
                    <p class="af-v2-hint af-st-history-note">
                        {move || tt(
                            context,
                            "Archive filters apply after leaving the field.",
                        )}
                    </p>
                </div>
                {move || {
                    history.error.get().map(|e| {
                        view! {
                            <div
                                role="alert"
                                class="af-v2-callout af-st-callout-row"
                                data-tone="bad"
                            >
                                <div class="af-v2-callout-title">
                                    <Icon name=IconName::CircleAlert />
                                    <p>
                                        {move || tt(
                                            context,
                                            &(if e.status == 409 {
                                                tt_with(
                                                    context,
                                                    "Snapshot expired or invalidated: {error}. Restart the query from page one.",
                                                    &[("error", &(e.message).to_string())],
                                                )
                                            } else {
                                                e.message.clone()
                                            }),
                                        )}
                                    </p>
                                </div>
                                <div class="af-st-callout-actions">
                                    <button
                                        type="button"
                                        class="af-v2-btn af-v2-btn--sm"
                                        on:click=move |_| {
                                            query.update(HistoryQuery::reset);
                                            history.refresh();
                                        }
                                    >
                                        <Icon name=IconName::RefreshCw />
                                        {move || tt(context, "Restart history snapshot")}
                                    </button>
                                </div>
                            </div>
                        }
                    })
                }}
                <Show when=move || snapshot_invalid.get()>
                    <div
                        role="alert"
                        class="af-v2-callout af-st-callout-row"
                        data-tone="bad"
                    >
                        <div class="af-v2-callout-title">
                            <Icon name=IconName::CircleAlert />
                            <p>
                                {move || tt(
                                    context,
                                    "Analytics snapshot expired or changed. Restart history from page one.",
                                )}
                            </p>
                        </div>
                        <div class="af-st-callout-actions">
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                on:click=move |_| {
                                    query.update(HistoryQuery::reset);
                                    history.refresh();
                                    snapshot_invalid.set(false);
                                }
                            >
                                <Icon name=IconName::RefreshCw />
                                {move || tt(context, "Restart history snapshot")}
                            </button>
                        </div>
                    </div>
                </Show>
                <Show when=move || history.loading.get()>
                    <p role="status" class="af-st-loading-status">
                        {move || tt(context, "Loading history snapshot…")}
                    </p>
                </Show>
                <div
                    class="af-v2-panel af-st-history-table-panel"
                    data-overflows=move || (rows.with(Vec::len) > 10).to_string()
                >
                    // Column widths have ONE source: the px widths and the
                    // container-query column tiers on `col[data-grid-col]` in
                    // input.css ("Streaming v2: history & administration (B4)",
                    // `--af-st-col-*`). The columns therefore keep the default
                    // width hint; a `.narrow()`/`.medium()`/`.wide()` here would
                    // have no effect.
                    <DataGrid
                        rows=grid_rows
                        columns=vec![
                            GridColumn::new("startedAt", "Started (UTC)"),
                            GridColumn::new("itemName", "Media title"),
                            GridColumn::new("seriesName", "Series"),
                            GridColumn::new("userName", "Viewer"),
                            GridColumn::label("provider", "Provider"),
                            GridColumn::new("itemType", "Media type")
                                .display_by(DISPLAY_ITEM_TYPE_KEY),
                            // r8 R4.2 [FC7-2]: the header has its own short key; the filter
                            // label and the KPI keep "Play method".
                            GridColumn::label("playMethod", "Streaming.playMethodColumn")
                                .display_by(DISPLAY_PLAY_METHOD_KEY),
                            GridColumn::duration("watchedSecs", "Watched seconds"),
                            GridColumn::label("provenance", "Evidence"),
                            GridColumn::label("policyStatus", "Policy"),
                        ]
                        label="Canonical playback history; worker-backed page search"
                        search_placeholder="Filter this page"
                        on_select=inspect_row
                    />
                    <div class="af-st-table-foot">
                        <div class="af-st-table-foot-meta">
                            // r6 R4.5: touch mode hides the DataGrid's count line (its
                            // arrow-key hint has no use there), so the page's row count
                            // leads this line instead; input.css shows it in touch mode only.
                            <Show when=move || rows.with(|rows| !rows.is_empty())>
                                <span class="af-st-table-count tabular-nums">
                                    {move || {
                                        let count = rows.with(Vec::len);
                                        if count == 1 {
                                            tt(context, "1 row")
                                        } else {
                                            tt_with(context, "{total} rows", &[("total", &count.to_string())])
                                        }
                                    }}
                                </span>
                            </Show>
                            <span class="af-st-page-indicator tabular-nums">
                                {move || tt_with(
                                    context,
                                    "Page {page}",
                                    &[("page", &(query.with(|q| q.previous.len() + 1)).to_string())],
                                )}
                            </span>
                            <Show when=move || !page.with(|page| page.scope.as_of.trim().is_empty())>
                                <span class="af-st-scope-meta break-words">
                                    {move || {
                                        let scope = page.get().scope;
                                        let locale = crate::tabs::l10n::locale(context);
                                        let permission_label = format_history_permission_scope(
                                            &locale,
                                            &scope.permission_scope,
                                        );
                                        // r7 R4.6 [P5, F5]: the last segment never breaks
                                        // inside itself (de "koordinierte Weltzeit" hung alone
                                        // under "Seite 1").
                                        let date_label = keep_together(&format_history_date_semantics(
                                            &locale,
                                            &scope.date_semantics,
                                        ));
                                        segmented(tt_with(
                                            context,
                                            "As of {as_of} · expires {expires} · {snapshot} · {timezone}",
                                            &[
                                                ("as_of", &scope.as_of),
                                                ("expires", &scope.expires_at),
                                                ("snapshot", &permission_label),
                                                ("timezone", &date_label),
                                            ],
                                        ))
                                    }}
                                </span>
                            </Show>
                        </div>
                        <div class="af-st-pager">
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                disabled=move || {
                                    snapshot_invalid.get()
                                        || history.loading.get()
                                        || history.error.with(Option::is_some)
                                        || query.with(|q| q.previous.is_empty())
                                }
                                on:click=move |_| {
                                    query.update(|q| {
                                        if let Some(previous) = q.previous.pop() {
                                            q.cursor = previous;
                                        }
                                    })
                                }
                            >
                                <Icon name=IconName::ChevronLeft />
                                {move || tt(context, "Previous")}
                            </button>
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                disabled=move || {
                                    snapshot_invalid.get()
                                        || history.loading.get()
                                        || history.error.with(Option::is_some)
                                        || page.get().next_cursor.is_none()
                                }
                                on:click=move |_| {
                                    let data = page.get_untracked();
                                    let next = data.next_cursor.unwrap_or_default();
                                    let snapshot = data.scope.snapshot_token;
                                    if !next.is_empty() && !snapshot.is_empty() {
                                        query.update(|q| {
                                            q.previous.push(q.cursor.clone());
                                            q.cursor = next;
                                            q.snapshot = snapshot;
                                        });
                                    }
                                }
                            >
                                {move || tt(context, "Next")}
                                <Icon name=IconName::ChevronRight />
                            </button>
                        </div>
                    </div>
                    // r6 R4.6: below a 1370px panel the column tiers hide columns;
                    // input.css shows this line with the same container queries.
                    <Show when=move || rows.with(|rows| !rows.is_empty())>
                        <p class="af-v2-hint af-st-table-hint">
                            {move || tt(
                                context,
                                "Some columns are hidden at this width. Open a row for every field.",
                            )}
                        </p>
                    </Show>
                </div>
                {move || committed.get().and_then(|data| {
                    let snapshot = data.page.scope.snapshot_token;
                    (!snapshot.is_empty()).then(|| {
                        let conflict_query = data.query.clone();
                        let conflict_snapshot = snapshot.clone();
                        let conflict_server_epoch = data.server_epoch;
                        view! {
                            <HistoryAnalytics
                                query
                                committed_query=data.query
                                snapshot
                                on_conflict=Callback::new(move |()| {
                                    // A late conflict belongs only to the pair
                                    // that issued it, not a newer selection or server.
                                    if committed.try_get_untracked().flatten().is_some_and(|current| {
                                        current.query == conflict_query
                                            && current.page.scope.snapshot_token == conflict_snapshot
                                            && current.server_epoch == conflict_server_epoch
                                    }) {
                                        snapshot_invalid.set(true);
                                    }
                                })
                            />
                        }
                    })
                })}
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::{duration, recorded};
    use super::*;
    use serde_json::json;

    #[test]
    fn date_inputs_are_explicit_utc_rfc3339_bounds() {
        assert_eq!(history_date_param("2026-11-17"), "2026-11-17T00:00:00Z");
        assert_eq!(
            history_date_param("2026-11-17T03:30:00+01:00"),
            "2026-11-17T03:30:00+01:00"
        );
    }

    #[test]
    fn history_filter_changes_clear_snapshot_and_pagination() {
        let mut query = HistoryQuery::new();
        query.cursor = "cursor-a".into();
        query.snapshot = "snapshot-a".into();
        query.previous.push("previous".into());
        query.edit("window", "custom".into());
        assert_eq!(query.fields["window"], "custom");
        assert!(query.cursor.is_empty());
        assert!(query.snapshot.is_empty());
        assert!(query.previous.is_empty());
        assert_eq!(query.fields["pageSize"], "50");
    }

    #[test]
    fn committed_history_is_visible_only_for_its_request_query() {
        let original = HistoryQuery::new();
        let committed = CommittedHistory {
            query: original.clone(),
            revision: 4,
            epoch: 2,
            server_epoch: 7,
            page: HistoryPage::default(),
        };
        assert!(committed.matches(&original, 4, 2, 7));
        assert!(!committed.matches(&original, 5, 2, 7));
        assert!(!committed.matches(&original, 4, 3, 7));
        assert!(!committed.matches(&original, 4, 2, 8));

        let mut edited = original.clone();
        edited.edit("pageSize", "25".into());
        assert!(!committed.matches(&edited, 4, 2, 7));
        edited.edit("sort", "startedAsc".into());
        assert!(!committed.matches(&edited, 4, 2, 7));

        let mut next_page = original;
        next_page.cursor = "next".into();
        next_page.snapshot = "snapshot".into();
        next_page.previous.push(String::new());
        assert!(!committed.matches(&next_page, 4, 2, 7));
    }

    #[test]
    fn export_conflict_is_scoped_to_query_snapshot_revision_and_session() {
        let mut origin = CommittedHistory {
            query: HistoryQuery::new(),
            revision: 4,
            epoch: 2,
            server_epoch: 7,
            page: HistoryPage::default(),
        };
        origin.page.scope.snapshot_token = "snapshot-a".into();
        assert!(origin.same_export_scope(&origin));

        let mut current = origin.clone();
        current.query.edit("provider", "emby".into());
        assert!(!current.same_export_scope(&origin));

        current = origin.clone();
        current.page.scope.snapshot_token = "snapshot-b".into();
        assert!(!current.same_export_scope(&origin));

        // A refresh can repeat the same query and even the same token; its
        // revision still distinguishes the newer committed history.
        current = origin.clone();
        current.revision += 1;
        assert!(!current.same_export_scope(&origin));

        current = origin.clone();
        current.epoch += 1;
        assert!(!current.same_export_scope(&origin));

        current = origin.clone();
        current.server_epoch += 1;
        assert!(!current.same_export_scope(&origin));
    }

    #[test]
    fn durations_reject_invalid_evidence_and_keep_zero() {
        assert_eq!(duration("en", Some(3660.0)), "1h 1m");
        assert_eq!(duration("en", Some(0.0)), "0h 0m");
        assert_eq!(duration("en", Some(-1.0)), "Unrecorded");
        assert_eq!(duration("en", Some(f64::NAN)), "Unrecorded");
        assert_eq!(recorded("en", &json!({}), "codec"), "Unrecorded");
        assert_eq!(recorded("en", &json!({"codec":"h264"}), "codec"), "h264");
    }

    fn parse_archive_contract_fixture(raw: &str) -> Result<(HistoryPage, HistoryPage), String> {
        let root: Value = serde_json::from_str(raw)
            .map_err(|e| format!("malformed archive fixture JSON: {e}"))?;
        let obj = root
            .as_object()
            .ok_or_else(|| "archive fixture root must be a JSON object".to_string())?;
        let decode_page = |key: &str| -> Result<HistoryPage, String> {
            let slot = obj
                .get(key)
                .ok_or_else(|| format!("archive fixture missing required '{key}' page"))?;
            if !slot.is_object() {
                return Err(format!("archive fixture '{key}' page must be an object"));
            }
            serde_json::from_value::<HistoryPage>(slot.clone())
                .map_err(|e| format!("failed to decode archive fixture '{key}' HistoryPage: {e}"))
        };
        Ok((decode_page("administrative")?, decode_page("linked")?))
    }

    #[test]
    fn streaming_archive_fixture_decodes_administrative_and_linked_pages() {
        let from_env = std::env::var_os("AF_STREAMING_ARCHIVE_FIXTURE");
        let raw = if let Some(path) = &from_env {
            std::fs::read_to_string(path).unwrap_or_else(|e| {
                panic!(
                    "AF_STREAMING_ARCHIVE_FIXTURE={:?} unreadable (fail-closed): {e}",
                    path
                )
            })
        } else {
            json!({
                "administrative": {
                    "items": [{ "id": 1, "provider": "jellyfin", "itemName": "Title A", "provenance": "observed" }],
                    "counts": { "matchingRecords": 1, "confirmedPlays": 1 },
                    "scope": { "permissionScope": "administrative", "snapshotToken": "snap-admin" }
                },
                "linked": {
                    "items": [{ "id": 1, "provider": "jellyfin", "itemName": "Title A", "provenance": "observed" }],
                    "counts": { "matchingRecords": 1, "confirmedPlays": 1 },
                    "scope": { "permissionScope": "linked", "snapshotToken": "snap-linked" }
                }
            })
            .to_string()
        };

        let (administrative, linked) = parse_archive_contract_fixture(&raw)
            .expect("AF_STREAMING_ARCHIVE_FIXTURE must decode cleanly");
        assert!(!administrative.items.is_empty());
        assert!(!linked.items.is_empty());
        assert!(!administrative.scope.snapshot_token.is_empty());
        assert!(!linked.scope.snapshot_token.is_empty());

        // Verify fail-closed rejection on malformed/missing-slot JSON.
        assert!(parse_archive_contract_fixture("not-json").is_err());
        assert!(parse_archive_contract_fixture(r#"{"administrative":{}}"#).is_err());
    }

    #[test]
    fn history_counts_sentence_names_equal_figures_once() {
        let all = history_counts_key(Some(1284.0), Some(1284.0), Some(1284.0));
        assert_eq!(
            all,
            "{available} records, all confirmed plays · {watch_time} watch time · {undated} undated"
        );
        assert_eq!(
            history_counts_key(Some(1284.0), Some(1284.0), Some(1200.0)),
            "{available} records · {confirmed} confirmed plays · {watch_time} watch time · {undated} undated"
        );
        assert_eq!(
            history_counts_key(Some(40.0), Some(1284.0), Some(40.0)),
            "{matching} matching (all confirmed plays) / {available} available · {watch_time} watch time · {undated} undated"
        );
        let full = "{matching} matching / {available} available · {confirmed} confirmed plays · {watch_time} watch time · {undated} undated";
        assert_eq!(
            history_counts_key(Some(40.0), Some(1284.0), Some(39.0)),
            full
        );
        // Zero figures are never merged: no hits must not read "all confirmed plays".
        assert_eq!(history_counts_key(Some(0.0), Some(1284.0), Some(0.0)), full);
        assert_eq!(history_counts_key(Some(0.0), Some(0.0), Some(0.0)), full);
        // Unrecorded or invalid figures are never merged; each keeps its own place.
        assert_eq!(history_counts_key(None, None, None), full);
        assert_eq!(
            history_counts_key(Some(f64::NAN), Some(f64::NAN), Some(f64::NAN)),
            full
        );
        assert_eq!(history_counts_key(Some(5.0), None, Some(5.0)), "{matching} matching (all confirmed plays) / {available} available · {watch_time} watch time · {undated} undated");
        // Every placeholder of the full sentence survives in each shorter form, except the
        // one figure each form states once for two.
        for (key, dropped) in [
            (all, ["{matching}", "{confirmed}"].as_slice()),
            (
                history_counts_key(Some(1.0), Some(1.0), Some(0.0)),
                ["{matching}"].as_slice(),
            ),
            (
                history_counts_key(Some(1.0), Some(2.0), Some(1.0)),
                ["{confirmed}"].as_slice(),
            ),
        ] {
            for placeholder in [
                "{matching}",
                "{available}",
                "{confirmed}",
                "{watch_time}",
                "{undated}",
            ] {
                assert_eq!(
                    key.contains(placeholder),
                    !dropped.contains(&placeholder),
                    "{key}: {placeholder}"
                );
            }
        }
    }

    #[test]
    fn history_counts_and_scope_metadata_are_human_readable() {
        assert_eq!(format_history_count(Some(1284.0), "en"), "1,284");
        assert_eq!(format_history_count(Some(1284.0), "de"), "1.284");
        assert_eq!(format_history_count(Some(4.0), "en"), "4");
        assert_eq!(format_history_count(Some(0.0), "en"), "0");
        assert_eq!(format_history_count(None, "en"), "Unrecorded");
        assert_eq!(format_history_count(Some(-1.0), "en"), "Unrecorded");
        assert_eq!(format_history_count(Some(f64::NAN), "en"), "Unrecorded");

        assert_eq!(
            format_history_permission_scope("en", "admin_all"),
            "All viewers"
        );
        assert_eq!(
            format_history_permission_scope("en", "administrative"),
            "All viewers"
        );
        assert_eq!(
            format_history_permission_scope("en", "linked_user"),
            "Linked viewer"
        );
        assert_eq!(
            format_history_permission_scope("en", "custom_scope"),
            "Custom scope"
        );

        assert_eq!(format_history_date_semantics("en", "utc"), "UTC");
        assert_eq!(format_history_date_semantics("en", "UTC"), "UTC");
        assert_eq!(format_history_date_semantics("en", "local"), "Local time");
        assert_eq!(
            format_history_date_semantics("en", "UTC half-open windows"),
            "UTC half-open windows"
        );
    }

    #[test]
    fn keep_together_makes_every_space_no_break() {
        assert_eq!(keep_together("Local time"), "Local\u{a0}time");
        assert_eq!(
            keep_together("koordinierte Weltzeit"),
            "koordinierte\u{a0}Weltzeit"
        );
        assert_eq!(keep_together("UTC"), "UTC");
        assert!(!keep_together("UTC half-open windows").contains(' '));
    }

    #[test]
    fn middot_segments_split_only_at_the_separator() {
        assert_eq!(
            middot_segments("1,284 records · 2h watch time · 4 undated"),
            vec!["1,284 records", "2h watch time", "4 undated"]
        );
        assert_eq!(
            middot_segments("Stand: 4. Dez., 15:25 · läuft ab 4. Dez., 16:25"),
            vec!["Stand: 4. Dez., 15:25", "läuft ab 4. Dez., 16:25"]
        );
        // A bare middot without its spaces is part of a segment, not a separator.
        assert_eq!(middot_segments("a·b"), vec!["a·b"]);
        assert_eq!(middot_segments("one fact"), vec!["one fact"]);
        assert_eq!(
            middot_segments("a · b · c").join(" · "),
            "a · b · c",
            "joining the segments restores the text"
        );
    }

    #[test]
    fn action_scope_parts_keep_the_whole_label() {
        assert_eq!(
            action_scope_parts("Export CSV · all matches"),
            ("Export CSV".to_owned(), Some(" · all matches".to_owned()))
        );
        assert_eq!(
            action_scope_parts("导出 JSON · 本页"),
            ("导出 JSON".to_owned(), Some(" · 本页".to_owned()))
        );
        assert_eq!(
            action_scope_parts("New snapshot"),
            ("New snapshot".to_owned(), None)
        );
        for label in [
            "Export CSV · all matches",
            "CSV exportieren · alle Treffer",
            "Plain",
        ] {
            let (action, scope) = action_scope_parts(label);
            assert_eq!(format!("{action}{}", scope.unwrap_or_default()), label);
        }
    }

    #[test]
    fn history_enums_localize_while_preserving_raw_fields_for_drawer_and_chips() {
        for (locale, expected_movie, expected_direct_play, expected_transcode) in [
            ("en", "Movie", "Direct play", "Transcode"),
            ("de", "Film", "Direkte Wiedergabe", "Transkodieren"),
            ("dk", "Film", "Direkte afspilning", "Omkode"),
            ("es", "Película", "Reproducción directa", "Transcodificar"),
            ("fr", "Film", "Lecture directe", "Transcoder"),
            ("zh", "电影", "直接播放", "转码"),
        ] {
            assert_eq!(localize_history_item_type(locale, "Movie"), expected_movie);
            assert_eq!(
                localize_history_play_method(locale, "DirectPlay"),
                expected_direct_play
            );
            assert_eq!(
                localize_history_play_method(locale, "Transcode"),
                expected_transcode
            );
        }

        let raw = json!({
            "id": 7,
            "itemType": "Movie",
            "playMethod": "DirectPlay"
        });
        let localized = localize_history_grid_rows(vec![raw.clone()], "de");
        assert_eq!(localized[0]["itemType"], "Movie");
        assert_eq!(localized[0][DISPLAY_ITEM_TYPE_KEY], "Film");
        assert_eq!(localized[0]["playMethod"], "DirectPlay");
        assert_eq!(localized[0][DISPLAY_PLAY_METHOD_KEY], "Direkte Wiedergabe");

        let restored = strip_synthetic_display_fields(localized[0].clone());
        assert_eq!(restored, raw);
    }
}
