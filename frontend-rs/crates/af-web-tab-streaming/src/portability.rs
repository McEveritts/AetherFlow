//! Native archive export, typed summaries, and reviewed restore.
use super::common::*;
use af_models::api_streaming::portability::{
    OmittedSamples, PreviewRequest, PreviewResponse, RestoreMode, RestoreRequest, RestoreResponse,
};
use af_web_core::api::{current_auth_epoch, json_body, ApiClient};
use af_web_shared::l10n::{tt, tt_with, ConfirmDialog};
use af_web_shared::state::{app, AppContext};
use af_web_shared::typed_feedback::is_decode_error;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use wasm_bindgen_futures::{spawn_local, JsFuture};

const MAX_ARCHIVE_RAW_BYTES: usize = 8 * 1024 * 1024;
const MAX_REQUEST_BODY_BYTES: usize = 10 * 1024 * 1024;

const ERR_ARCHIVE_RAW_SIZE: &str =
    "Choose an archive of 1 byte to 8 MiB (leaves headroom for the 10 MiB request wrapper).";
const ERR_ARCHIVE_FILE_TOO_LARGE: &str =
    "Archive exceeds 8 MiB raw limit (10 MiB max with request wrapper).";
const ERR_ARCHIVE_FORMAT: &str =
    "Choose a native aetherflow.streaming-history archive with manifest and data.";
const ERR_REQUEST_ENVELOPE_SIZE: &str =
    "Serialized archive request exceeds the 10 MiB backend limit.";

fn validate_raw_archive_len(len: usize) -> Result<(), &'static str> {
    if len == 0 || len > MAX_ARCHIVE_RAW_BYTES {
        Err(ERR_ARCHIVE_RAW_SIZE)
    } else {
        Ok(())
    }
}

fn validate_request_envelope(body: &Value) -> Result<(), &'static str> {
    match serde_json::to_vec(body) {
        Ok(bytes) if bytes.len() <= MAX_REQUEST_BODY_BYTES => Ok(()),
        _ => Err(ERR_REQUEST_ENVELOPE_SIZE),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportManifestOmitted {
    #[serde(default)]
    omitted_samples: Option<OmittedSamples>,
}

#[derive(Deserialize)]
struct ExportArchiveOmitted {
    manifest: ExportManifestOmitted,
}

fn parse_omitted_headers(
    telemetry: Option<&str>,
    session: Option<&str>,
    bandwidth: Option<&str>,
) -> Option<Option<OmittedSamples>> {
    let status = telemetry?.trim();
    if status.eq_ignore_ascii_case("complete") {
        return Some(None);
    }
    if !status.eq_ignore_ascii_case("partial") {
        return None;
    }
    let session_samples = session?.trim().parse::<usize>().ok()?;
    let bandwidth_samples = bandwidth?.trim().parse::<usize>().ok()?;
    let omitted = OmittedSamples {
        session_samples,
        bandwidth_samples,
    };
    (!omitted.is_empty()).then_some(Some(omitted))
}

fn extract_omitted_samples_from_json(raw: &str) -> Option<OmittedSamples> {
    serde_json::from_str::<ExportArchiveOmitted>(raw)
        .ok()
        .and_then(|archive| archive.manifest.omitted_samples)
        .filter(|omitted| !omitted.is_empty())
}

fn preview_summary_json(summary: &PreviewResponse) -> Value {
    let mut object = json!({
        "mode": summary.mode,
        "archiveCounts": summary.archive_counts,
        "targetCounts": summary.target_counts,
        "plan": summary.plan,
        "replacementCounts": summary.replacement_counts,
        "replacementNotice": summary.replacement_notice,
        "conflicts": summary.conflicts,
        "expiresAt": summary.expires_at
    });
    if let Some(map) = object.as_object_mut() {
        if let Some(omitted) = summary
            .omitted_samples
            .as_ref()
            .filter(|omitted| !omitted.is_empty())
        {
            map.insert("omittedSamples".into(), json!(omitted));
        }
        if let Some(notice) = &summary.partial_telemetry_notice {
            map.insert("partialTelemetryNotice".into(), json!(notice));
        }
    }
    object
}

fn partial_preview_warning(
    context: AppContext,
    mode: RestoreMode,
    summary: &PreviewResponse,
) -> Option<String> {
    if let Some(omitted) = summary
        .omitted_samples
        .as_ref()
        .filter(|omitted| !omitted.is_empty())
    {
        let session = omitted.session_samples.to_string();
        let bandwidth = omitted.bandwidth_samples.to_string();
        Some(if mode == RestoreMode::Replace {
            tt_with(
                context,
                "Partial telemetry archive: {session} earlier session samples and {bandwidth} earlier bandwidth samples were omitted during export. Replacing history will delete destination samples and restore only the retained subset.",
                &[("session", &session), ("bandwidth", &bandwidth)],
            )
        } else {
            tt_with(
                context,
                "Partial telemetry archive: {session} earlier session samples and {bandwidth} earlier bandwidth samples were omitted during export. Merging will not restore those omitted earlier samples.",
                &[("session", &session), ("bandwidth", &bandwidth)],
            )
        })
    } else {
        summary.partial_telemetry_notice.clone()
    }
}

fn confirm_restore_message(
    context: AppContext,
    mode: RestoreMode,
    summary: &PreviewResponse,
) -> String {
    if mode == RestoreMode::Replace {
        if let Some(omitted) = summary
            .omitted_samples
            .as_ref()
            .filter(|omitted| !omitted.is_empty())
        {
            let session = omitted.session_samples.to_string();
            let bandwidth = omitted.bandwidth_samples.to_string();
            return tt_with(
                context,
                "This partial archive omitted {session} earlier session samples and {bandwidth} earlier bandwidth samples; replacement mode will delete destination samples and restore only the retained subset. Confirm only the exact server-generated plan you reviewed; the signed token and archive are sent unchanged.",
                &[("session", &session), ("bandwidth", &bandwidth)],
            );
        }
    }
    tt(
        context,
        "Replacement mode can remove existing history. Confirm only the exact server-generated plan you reviewed; the signed token and archive are sent unchanged.",
    )
}

/// The archive goes back to the server exactly as it was read: its digest covers every key, so the
/// browser checks only that the file is a native archive.
fn prepare_preview_request(
    mode: RestoreMode,
    content: &str,
) -> Result<PreviewRequest<Value>, &'static str> {
    validate_raw_archive_len(content.len())?;
    let archive = serde_json::from_str::<Value>(content)
        .ok()
        .filter(|archive| {
            archive["manifest"]["format"] == "aetherflow.streaming-history"
                && archive["data"].is_object()
        })
        .ok_or(ERR_ARCHIVE_FORMAT)?;
    let request = PreviewRequest { mode, archive };
    validate_request_envelope(&json_body(&request))?;
    Ok(request)
}

#[component]
pub(super) fn HistoryPortability(on_changed: Callback<()>) -> impl IntoView {
    let context = app();
    let raw = RwSignal::new(String::new());
    let mode = RwSignal::new(RestoreMode::Merge);
    let frozen = RwSignal::new(None::<RestoreRequest<Value>>);
    let preview = RwSignal::new(None::<PreviewResponse>);
    let busy = RwSignal::new(false);
    let op_ticket = RwSignal::new(0u64);
    let approved = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let result = RwSignal::new(None::<String>);
    let export_omitted = RwSignal::new(None::<OmittedSamples>);
    let generation = RwSignal::new(0u64);
    let has_file = RwSignal::new(false);
    let export_abort = StoredValue::new_local(web_sys::AbortController::new().ok());
    on_cleanup(move || {
        export_abort.with_value(|controller| {
            if let Some(controller) = controller {
                controller.abort();
            }
        });
    });
    let reset_export_abort = move || {
        export_abort.update_value(|controller| {
            if let Some(old) = controller.take() {
                old.abort();
            }
            *controller = web_sys::AbortController::new().ok();
        });
    };
    let invalidate = Callback::new(move |(): ()| {
        preview.set(None);
        frozen.set(None);
        approved.set(false);
        confirm.set(false);
        generation.update(|n| *n = n.wrapping_add(1));
    });
    let last_epochs = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
        context.area_revocation_epoch_untracked(af_web_shared::state::PeerArea::Settings),
    ));
    Effect::new(move |_| {
        let next = (
            context.session_epoch.get(),
            context.server_epoch.get(),
            context.area_revocation_epoch(af_web_shared::state::PeerArea::Settings),
        );
        if last_epochs.get_value() == next {
            return;
        }
        last_epochs.set_value(next);
        reset_export_abort();
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        invalidate.run(());
        result.set(None);
        export_omitted.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(af_web_shared::state::PeerArea::Settings) {
            reset_export_abort();
            op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            invalidate.run(());
        }
    });
    let export = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(af_web_shared::state::PeerArea::Settings)
        {
            return;
        }
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = op_ticket.get_untracked();
        let fence = af_web_shared::busy::AreaFence::capture(
            context,
            af_web_shared::state::PeerArea::Settings,
            true,
            true,
            op_ticket,
            ticket,
        );
        let auth_epoch = current_auth_epoch();
        let signal = export_abort
            .with_value(|controller| controller.as_ref().map(web_sys::AbortController::signal));
        export_omitted.set(None);
        busy.set(true);
        let mut busy_guard =
            af_web_shared::busy::BusyGuard::for_generation(busy, op_ticket, ticket);
        spawn_local(async move {
            let is_current = || {
                busy.try_get_untracked().is_some()
                    && fence.is_valid()
                    && current_auth_epoch() == auth_epoch
            };
            let response: Result<(), String> = async {
                let response = ApiClient
                    .fetch_raw_body_with_signal(
                        "/api/v1/admin/streaming/portability/export",
                        "GET",
                        None,
                        None,
                        &[("Accept", "application/json")],
                        signal.as_ref(),
                    )
                    .await
                    .map_err(|e| e.message)?;
                if !is_current() {
                    return Ok(());
                }
                if !response.ok() {
                    return Err(tt_with(
                        context,
                        "Archive export failed (HTTP {status}).",
                        &[(
                            "status",
                            &(tt(context, &(response.status()).to_string())).to_string(),
                        )],
                    ));
                }
                let headers = response.headers();
                let telemetry_header = headers
                    .get("x-aetherflow-archive-telemetry")
                    .ok()
                    .flatten();
                let omitted_session_header = headers
                    .get("x-aetherflow-omitted-session-samples")
                    .ok()
                    .flatten();
                let omitted_bw_header = headers
                    .get("x-aetherflow-omitted-bandwidth-samples")
                    .ok()
                    .flatten();
                let header_omitted = parse_omitted_headers(
                    telemetry_header.as_deref(),
                    omitted_session_header.as_deref(),
                    omitted_bw_header.as_deref(),
                );
                let blob = response.blob().await.map_err(|error| error.message)?;
                if !is_current() {
                    return Ok(());
                }
                download_blob(&blob, "aetherflow-streaming-archive.json")?;
                let omitted = match header_omitted {
                    Some(omitted) => omitted,
                    None => match JsFuture::from(blob.text()).await {
                        Ok(text) if is_current() => text
                            .as_string()
                            .as_deref()
                            .and_then(extract_omitted_samples_from_json),
                        _ => None,
                    },
                };
                if !is_current() {
                    return Ok(());
                }
                if let Some(omitted) = omitted {
                    let session = omitted.session_samples.to_string();
                    let bandwidth = omitted.bandwidth_samples.to_string();
                    export_omitted.set(Some(omitted));
                    context.toast_with(
                        "Partial telemetry archive exported: {session} earlier session samples and {bandwidth} earlier bandwidth samples were omitted to fit the 100,000-record archive limit.",
                        &[("session", &session), ("bandwidth", &bandwidth)],
                        false,
                    );
                }
                Ok(())
            }
            .await;
            if !is_current() {
                return;
            }
            busy_guard.release();
            if let Err(e) = response {
                result.set(Some(e));
            }
        });
    });
    let get_preview = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(af_web_shared::state::PeerArea::Settings)
        {
            return;
        }
        invalidate.run(());
        let content = raw.get_untracked();
        let request = match prepare_preview_request(mode.get_untracked(), &content) {
            Ok(request) => request,
            Err(message) => {
                result.set(Some(message.into()));
                return;
            }
        };
        let draft_ticket = generation.get_untracked();
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = op_ticket.get_untracked();
        let fence = af_web_shared::busy::AreaFence::capture(
            context,
            af_web_shared::state::PeerArea::Settings,
            true,
            true,
            op_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            af_web_shared::busy::BusyGuard::for_generation(busy, op_ticket, ticket);
        spawn_local(async move {
            let response = ApiClient
                .post_typed::<PreviewResponse>(
                    "/api/v1/admin/streaming/portability/preview",
                    Some(&json_body(&request)),
                )
                .await;
            if busy.try_get_untracked().is_none()
                || generation.try_get_untracked() != Some(draft_ticket)
                || !fence.is_valid()
            {
                return;
            }
            busy_guard.release();
            match response {
                Ok(data) => {
                    if data.approval_token.is_empty() {
                        result.set(Some(
                            "Archive preview is missing its approval token.".into(),
                        ));
                        return;
                    }
                    frozen.set(Some(RestoreRequest {
                        mode: request.mode,
                        archive: request.archive,
                        approval_token: data.approval_token.clone(),
                    }));
                    preview.set(Some(data));
                    result.set(None);
                }
                Err(e) => result.set(Some(e.message)),
            }
        });
    });
    let restore = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || !approved.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(af_web_shared::state::PeerArea::Settings)
        {
            return;
        }
        let Some(request) = frozen.get_untracked() else {
            return;
        };
        if preview
            .with_untracked(|preview| timestamp(&preview.as_ref()?.expires_at))
            .is_none_or(|expires| expires as f64 <= js_sys::Date::now())
        {
            invalidate.run(());
            result.set(Some(
                "Restore preview expired. Preview the archive again.".into(),
            ));
            return;
        }
        let draft_ticket = generation.get_untracked();
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = op_ticket.get_untracked();
        let fence = af_web_shared::busy::AreaFence::capture(
            context,
            af_web_shared::state::PeerArea::Settings,
            true,
            true,
            op_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            af_web_shared::busy::BusyGuard::for_generation(busy, op_ticket, ticket);
        spawn_local(async move {
            let response = ApiClient
                .post_typed::<RestoreResponse>(
                    "/api/v1/admin/streaming/portability/restore",
                    Some(&json_body(&request)),
                )
                .await;
            if busy.try_get_untracked().is_none()
                || generation.try_get_untracked() != Some(draft_ticket)
                || !fence.is_valid()
            {
                return;
            }
            busy_guard.release();
            match response {
                Ok(data) => {
                    result.set(Some(pretty_json(&data)));
                    on_changed.run(());
                    context.toast(tt(context, "Reviewed archive restore applied; inspect the backup verification receipt."),false);
                }
                Err(e) => {
                    // The archive is restored even when the answer cannot be read.
                    if is_decode_error(&e) {
                        on_changed.run(());
                    }
                    result.set(Some(if e.status == 409 {
                        tt_with(
                            context,
                            "Restore preview is stale. Preview again. {error}",
                            &[("error", &(e.message).to_string())],
                        )
                    } else {
                        e.message
                    }));
                }
            }
            invalidate.run(());
        });
    });
    view! {
        <div class="af-st-form">
            <div class="af-st-form-actions">
                <button
                    type="button"
                    class="af-v2-btn"
                    disabled=move || {
                        busy.get() || !context.can_write_area(af_web_shared::state::PeerArea::Settings)
                    }
                    title=move || {
                        context
                            .area_block_reason(af_web_shared::state::PeerArea::Settings, true)
                            .unwrap_or_default()
                    }
                    on:click=move |_| export.run(())
                >
                    <Icon name=IconName::Download />
                    {move || tt(context, "Export native JSON archive")}
                </button>
            </div>
            <p class="af-v2-hint">
                {move || tt(
                    context,
                    "Native JSON export preserves all playback history, labels, and tracking policy up to 100,000 total records and 8 MiB. Routine session and bandwidth samples beyond remaining capacity are truncated (oldest omitted) and flagged in the archive manifest.",
                )}
            </p>
            {move || {
                export_omitted.get().map(|omitted| {
                    view! {
                        <div role="alert" class="af-v2-callout" data-tone="warn">
                            <div class="af-v2-callout-title">
                                <Icon name=IconName::ShieldAlert />
                                <span>
                                    {move || tt_with(
                                        context,
                                        "Partial telemetry archive exported: {session} earlier session samples and {bandwidth} earlier bandwidth samples were omitted to fit the 100,000-record archive limit.",
                                        &[
                                            ("session", &omitted.session_samples.to_string()),
                                            ("bandwidth", &omitted.bandwidth_samples.to_string()),
                                        ],
                                    )}
                                </span>
                            </div>
                        </div>
                    }
                })
            }}
            <hr class="af-v2-divider" />
            <div class="af-st-form-pair">
                <label class="af-v2-field">
                    <span>{move || tt(context, "Restore mode")}</span>
                    <select
                        class="af-v2-input af-v2-select"
                        disabled=move || busy.get()
                        prop:value=move || match mode.get() {
                            RestoreMode::Merge => "merge",
                            RestoreMode::Replace => "replace",
                        }
                        on:change=move |e| {
                            mode.set(if event_target_value(&e) == "replace" {
                                RestoreMode::Replace
                            } else {
                                RestoreMode::Merge
                            });
                            invalidate.run(());
                        }
                    >
                        <option value="merge">{move || tt(context, "Merge")}</option>
                        <option value="replace">{move || tt(context, "Replace history")}</option>
                    </select>
                </label>
                <label class="af-v2-field">
                    <span>{"Native archive JSON file (maximum 8 MiB raw to fit 10 MiB request limit)"}</span>
                    <input
                        type="file"
                        class="af-v2-input af-st-file-input"
                        accept=".json,application/json"
                        data-has-file=move || has_file.get().to_string()
                        disabled=move || busy.get()
                        on:change=move |e| {
                            let input = event_target::<web_sys::HtmlInputElement>(&e);
                            let file = input.files().and_then(|files| files.get(0));
                            has_file.set(file.is_some());
                            if let Some(file) = file {
                                invalidate.run(());
                                if file.size() > MAX_ARCHIVE_RAW_BYTES as f64 {
                                    result.set(Some(ERR_ARCHIVE_FILE_TOO_LARGE.into()));
                                    return;
                                }
                                let ticket = generation.get_untracked();
                                spawn_local(async move {
                                    let result_value = JsFuture::from(file.text()).await;
                                    if generation.try_get_untracked() != Some(ticket) {
                                        return;
                                    }
                                    match result_value {
                                        Ok(v) => raw.set(v.as_string().unwrap_or_default()),
                                        Err(e) => result.set(Some(js_error(e))),
                                    }
                                });
                            }
                        }
                    />
                </label>
            </div>
            <label class="af-v2-field">
                <span>{move || tt(context, "Archive JSON")}</span>
                <textarea
                    rows="8"
                    class="af-v2-input af-v2-input--mono af-st-json-textarea"
                    disabled=move || busy.get()
                    prop:value=move || raw.get()
                    on:input=move |e| {
                        raw.set(event_target_value(&e));
                        invalidate.run(());
                    }
                ></textarea>
            </label>
            <div class="af-st-form-actions">
                <button
                    type="button"
                    class="af-v2-btn"
                    disabled=move || {
                        busy.get() || !context.can_write_area(af_web_shared::state::PeerArea::Settings)
                    }
                    title=move || {
                        context
                            .area_block_reason(af_web_shared::state::PeerArea::Settings, true)
                            .unwrap_or_default()
                    }
                    on:click=move |_| get_preview.run(())
                >
                    {move || tt(context, "Preview restore diff")}
                </button>
            </div>
            <Show when=move || preview.with(Option::is_some)>
                <div class="af-st-preview-block">
                    {move || {
                        let warning = preview
                            .with(|p| partial_preview_warning(context, mode.get(), p.as_ref()?));
                        warning.map(|text| {
                            view! {
                                <div role="alert" class="af-v2-callout" data-tone="warn">
                                    <div class="af-v2-callout-title">
                                        <Icon name=IconName::ShieldAlert />
                                        <span>{text}</span>
                                    </div>
                                </div>
                            }
                        })
                    }}
                    <pre class="af-v2-code af-code af-st-code-preview">
                        {move || {
                            preview.with(|p| p.as_ref().map(|p| pretty_json(&preview_summary_json(p))))
                        }}
                    </pre>
                    <label class="af-st-check-row">
                        <input
                            type="checkbox"
                            class="af-v2-check"
                            disabled=move || busy.get()
                            prop:checked=move || approved.get()
                            on:change=move |e| approved.set(event_target_checked(&e))
                        />
                        <span>
                            {move || tt(
                                context,
                                "I reviewed the exact merge / replacement plan and authorize this restore.",
                            )}
                        </span>
                    </label>
                    <div class="af-st-form-foot">
                        <button
                            type="button"
                            class="af-v2-btn-primary"
                            disabled=move || {
                                busy.get()
                                    || !approved.get()
                                    || !context.can_write_area(af_web_shared::state::PeerArea::Settings)
                            }
                            title=move || {
                                context
                                    .area_block_reason(af_web_shared::state::PeerArea::Settings, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if context
                                    .can_write_area_untracked(af_web_shared::state::PeerArea::Settings)
                                {
                                    confirm.set(true);
                                }
                            }
                        >
                            {move || tt(context, "Restore approved archive")}
                        </button>
                    </div>
                </div>
            </Show>
            {move || {
                result.get().map(|result| {
                    view! {
                        <pre role="status" class="af-v2-code af-code af-st-code-preview">
                            {move || tt(context, &result)}
                        </pre>
                    }
                })
            }}
            <ConfirmDialog
                open=confirm
                title="Restore the reviewed streaming archive?"
                message=Signal::derive(move || {
                    preview
                        .with(|p| {
                            p.as_ref()
                                .map(|p| confirm_restore_message(context, mode.get(), p))
                        })
                        .unwrap_or_default()
                })
                busy=Signal::derive(move || busy.get())
                on_confirm=restore
            />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_models::api_streaming::portability::StreamingArchive;

    fn parse_portability_contract_fixture(
        raw: &str,
    ) -> Result<(StreamingArchive, PreviewResponse, RestoreResponse), String> {
        let root: Value = serde_json::from_str(raw)
            .map_err(|e| format!("malformed portability fixture JSON: {e}"))?;
        let obj = root
            .as_object()
            .ok_or_else(|| "portability fixture root must be a JSON object".to_string())?;
        let archive_val = obj
            .get("archive")
            .ok_or_else(|| "portability fixture missing 'archive'".to_string())?;
        let preview_val = obj
            .get("preview")
            .ok_or_else(|| "portability fixture missing 'preview'".to_string())?;
        let restored_val = obj
            .get("restored")
            .ok_or_else(|| "portability fixture missing 'restored'".to_string())?;
        let archive: StreamingArchive = serde_json::from_value(archive_val.clone())
            .map_err(|e| format!("failed to decode portability fixture archive: {e}"))?;
        let preview: PreviewResponse = serde_json::from_value(preview_val.clone())
            .map_err(|e| format!("failed to decode portability fixture preview: {e}"))?;
        let restored: RestoreResponse = serde_json::from_value(restored_val.clone())
            .map_err(|e| format!("failed to decode portability fixture restored: {e}"))?;
        Ok((archive, preview, restored))
    }

    #[test]
    fn streaming_portability_fixture_decodes_archive_preview_and_restored() {
        let from_env = std::env::var_os("AF_STREAMING_PORTABILITY_FIXTURE");
        let raw = if let Some(path) = &from_env {
            std::fs::read_to_string(path).unwrap_or_else(|e| {
                panic!(
                    "AF_STREAMING_PORTABILITY_FIXTURE={:?} unreadable (fail-closed): {e}",
                    path
                )
            })
        } else {
            let counts = json!({
                "history": 0,
                "labels": 0,
                "sessionSamples": 0,
                "bandwidthSamples": 0,
                "trackingPolicies": 1
            });
            json!({
                "archive": {
                    "manifest": {
                        "format": "aetherflow.streaming-history",
                        "formatVersion": 1,
                        "schemaVersion": 1,
                        "provenanceVersion": 1,
                        "exportedAt": "2026-11-30T00:00:00Z",
                        "recordCounts": counts,
                        "redactedFields": [],
                        "omittedTables": [],
                        "sha256": "digest"
                    },
                    "data": {
                        "history": [],
                        "labels": [],
                        "sessionSamples": [],
                        "bandwidthSamples": [],
                        "trackingPolicy": {
                            "minimumWatchSecs": 0,
                            "excludedUsers": "[]",
                            "excludedLibraries": "[]",
                            "reconnectWindowSecs": 0
                        }
                    }
                },
                "preview": {
                    "mode": "merge",
                    "approvalToken": "inline-approval-token",
                    "archiveCounts": { "history": 1 },
                    "targetCounts": { "history": 0 },
                    "plan": { "insert": { "history": 1 } },
                    "conflicts": [],
                    "expiresAt": "2026-12-01T00:00:00Z"
                },
                "restored": { "mode": "merge", "backupVerified": true }
            })
            .to_string()
        };

        let (archive, preview, restored) = parse_portability_contract_fixture(&raw)
            .expect("AF_STREAMING_PORTABILITY_FIXTURE must decode cleanly");
        assert_eq!(archive.manifest.format, "aetherflow.streaming-history");
        assert!(!preview.approval_token.is_empty());
        assert!(restored.backup_verified);

        // Verify fail-closed rejection on malformed/missing-slot JSON.
        assert!(parse_portability_contract_fixture("{bad").is_err());
        assert!(parse_portability_contract_fixture(r#"{"archive":{}}"#).is_err());
    }
}
