//! Expiring server previews and reviewed reconciliation mutations.
use super::common::*;
use af_models::api_streaming::imports::{
    ReconciliationApplyRequest, ReconciliationApplyResponse, ReconciliationPreviewRequest,
    ReconciliationPreviewResponse,
};
use af_web_core::api::{json_body, ApiClient};
use af_web_shared::l10n::{tt, tt_with, ConfirmDialog};
use af_web_shared::state::app;
use af_web_shared::typed_feedback::is_decode_error;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;
#[component]
pub(super) fn HistoryReconciliation(on_changed: Callback<()>) -> impl IntoView {
    let context = app();
    let ids = RwSignal::new(String::new());
    let limit = RwSignal::new("1000".to_string());
    let preview = RwSignal::new(None::<ReconciliationPreviewResponse>);
    let approved = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let op_ticket = RwSignal::new(0u64);
    let confirm = RwSignal::new(false);
    let result = RwSignal::new(None::<String>);
    let generation = RwSignal::new(0u64);
    let invalidate = Callback::new(move |(): ()| {
        preview.set(None);
        approved.set(false);
        confirm.set(false);
        generation.update(|n| *n = n.wrapping_add(1));
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(af_web_shared::state::PeerArea::Services);
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        invalidate.run(());
        result.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(af_web_shared::state::PeerArea::Services) {
            op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            invalidate.run(());
        }
    });
    let get_preview = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(af_web_shared::state::PeerArea::Services)
        {
            return;
        }
        invalidate.run(());
        let parsed: Result<Vec<i64>, _> = ids
            .get_untracked()
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .map(str::parse::<i64>)
            .collect();
        let Ok(mut candidate_ids) = parsed else {
            result.set(Some(
                "Candidate IDs must be comma-separated positive integers.".into(),
            ));
            return;
        };
        candidate_ids.sort_unstable();
        candidate_ids.dedup();
        let limit_value = limit
            .get_untracked()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=1000).contains(n));
        if limit_value.is_none()
            || candidate_ids.len() > 1000
            || candidate_ids.iter().any(|n| *n <= 0)
        {
            result.set(Some(
                "Use at most 1000 positive IDs and a limit of 1..1000.".into(),
            ));
            return;
        }
        let draft_ticket = generation.get_untracked();
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = op_ticket.get_untracked();
        let fence = af_web_shared::busy::AreaFence::capture(
            context,
            af_web_shared::state::PeerArea::Services,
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
                .post_typed::<ReconciliationPreviewResponse>(
                    "/api/v1/admin/streaming/reconciliation/preview",
                    Some(&json_body(&ReconciliationPreviewRequest {
                        candidate_ids,
                        limit: limit_value,
                    })),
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
                    preview.set(Some(data));
                    result.set(None);
                }
                Err(e) => result.set(Some(e.message)),
            }
        });
    });
    let apply = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || !approved.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(af_web_shared::state::PeerArea::Services)
        {
            return;
        }
        let Some(data) = preview.get_untracked() else {
            return;
        };
        if timestamp(&data.expires_at).is_none_or(|expires| expires as f64 <= js_sys::Date::now()) {
            invalidate.run(());
            result.set(Some(
                "Reconciliation preview expired. Generate a new preview.".into(),
            ));
            return;
        }
        let body = json_body(&ReconciliationApplyRequest {
            preview_hash: data.preview_hash,
            approval_token: data.approval_token,
        });
        let draft_ticket = generation.get_untracked();
        op_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = op_ticket.get_untracked();
        let fence = af_web_shared::busy::AreaFence::capture(
            context,
            af_web_shared::state::PeerArea::Services,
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
                .post_typed::<ReconciliationApplyResponse>(
                    "/api/v1/admin/streaming/reconciliation/apply",
                    Some(&body),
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
                    context.toast(tt(context, "Reviewed reconciliation applied. Inspect its audit and backup receipt."),
                        false,
                    );
                }
                Err(e) => {
                    // The changes are applied even when the answer cannot be read.
                    if is_decode_error(&e) {
                        on_changed.run(());
                    }
                    result.set(Some(if e.status == 409 {
                        tt_with(
                            context,
                            "Preview is stale; generate a new diff. {error}",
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
            <div class="af-v2-callout" data-tone="warn">
                <div class="af-v2-callout-title">
                    <Icon name=IconName::ShieldAlert />
                    <span>{move || tt(context, "Review before applying")}</span>
                </div>
                <p class="af-st-callout-copy">
                    {move || tt(
                        context,
                        "A suspected legacy classification is a proposal, not proof of fabricated evidence. Review upstream records and each before/after change. Apply is bound to the exact preview hash, actor, revision and expiring token.",
                    )}
                </p>
            </div>
            <div class="af-st-form-pair">
                <label class="af-v2-field">
                    <span>{move || tt(context, "Candidate IDs (empty selects the bounded legacy cohort)")}</span>
                    <input
                        class="af-v2-input"
                        disabled=move || busy.get()
                        prop:value=move || ids.get()
                        on:input=move |e| {
                            ids.set(event_target_value(&e));
                            invalidate.run(());
                        }
                    />
                </label>
                <label class="af-v2-field">
                    <span>{move || tt(context, "Maximum candidates")}</span>
                    <input
                        type="number"
                        min="1"
                        max="1000"
                        class="af-v2-input tabular-nums"
                        disabled=move || busy.get()
                        prop:value=move || limit.get()
                        on:input=move |e| {
                            limit.set(event_target_value(&e));
                            invalidate.run(());
                        }
                    />
                </label>
            </div>
            <div class="af-st-form-actions">
                <button
                    type="button"
                    class="af-v2-btn"
                    disabled=move || {
                        busy.get() || !context.can_write_area(af_web_shared::state::PeerArea::Services)
                    }
                    title=move || {
                        context
                            .area_block_reason(af_web_shared::state::PeerArea::Services, true)
                            .unwrap_or_default()
                    }
                    on:click=move |_| get_preview.run(())
                >
                    {move || tt(context, "Generate server dry-run diff")}
                </button>
            </div>
            <Show when=move || preview.with(Option::is_some)>
                <div class="af-st-preview-block">
                    <p class="af-v2-meta break-all">
                        {move || {
                            preview.with(|p| {
                                p.as_ref().map(|p| {
                                    tt_with(
                                        context,
                                        "Preview {preview} · {affected} affected rows · expires {expires}",
                                        &[
                                            ("preview", &p.preview_hash),
                                            ("affected", &p.total_affected_rows.to_string()),
                                            ("expires", &p.expires_at),
                                        ],
                                    )
                                })
                            })
                        }}
                    </p>
                    <pre class="af-v2-code af-code af-st-code-preview">
                        {move || {
                            preview.with(|p| {
                                p.as_ref().map(|p| {
                                    pretty_json(&json!({
                                        "before": p.counts_before,
                                        "after": p.counts_after,
                                        "changes": p.affected_rows
                                    }))
                                })
                            })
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
                                "I verified upstream evidence and approve this exact reconciliation preview.",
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
                                    || !context.can_write_area(af_web_shared::state::PeerArea::Services)
                            }
                            title=move || {
                                context
                                    .area_block_reason(af_web_shared::state::PeerArea::Services, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if context
                                    .can_write_area_untracked(af_web_shared::state::PeerArea::Services)
                                {
                                    confirm.set(true);
                                }
                            }
                        >
                            {move || tt(context, "Apply reviewed reconciliation")}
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
                title="Apply the approved history reconciliation?"
                message="Apply only the reviewed before/after changes. The backend revalidates the signed preview and creates the reconciliation audit/backup receipt."
                busy=Signal::derive(move || busy.get())
                on_confirm=apply
            />
        </div>
    }
}
