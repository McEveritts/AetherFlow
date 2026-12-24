//! Explicit human decisions; the backend owns execution and audit timestamps.
use super::contracts::use_api_typed_when;
use crate::shell::pending_total;
use crate::state::{
    app, owned_resource_reads, run_resource_read, AppContext, PeerArea, ResourceReads,
};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{Badge, ConfirmDialog, EmptyState, Modal, TabPanel, TabsBar};
use crate::tabs::typed_feedback::is_decode_error;
use af_models::api_notifications::{
    ActionDecision, ActionRisk, ApprovalBlock, ApprovalEntry, PendingAction, PendingActionsPage,
    UnreadableAction,
};
use af_web_core::{api::ApiClient, draft::FormDraft};
use af_web_ui::{Icon, IconName, SkeletonBox, TabCount};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

const FALLBACK_TARGET_SCOPE: &str =
    "Scope is defined by the complete action payload below; inspect it before approval.";
const UNEXPECTED_DECISION: &str =
    "Unexpected action response. Refresh the inbox to confirm the result.";

/// Catalog key of a risk class.
fn risk_label(risk: ActionRisk) -> &'static str {
    match risk {
        ActionRisk::Low => "LOW",
        ActionRisk::Medium => "MEDIUM",
        ActionRisk::High => "HIGH",
        ActionRisk::Critical => "CRITICAL",
        ActionRisk::Unknown => "Inbox.riskUnknown",
    }
}

/// Classes that need extra care, and a second confirmation before a decision.
fn is_elevated(risk: ActionRisk) -> bool {
    matches!(
        risk,
        ActionRisk::High | ActionRisk::Critical | ActionRisk::Unknown
    )
}

/// Risk is a fact about a request, not a state, so it is a plain tag. The
/// classes that call for extra care are set in stronger type, never a colour.
fn risk_tag_class(risk: ActionRisk) -> &'static str {
    if is_elevated(risk) {
        "af-tag af-inbox-risk-elevated"
    } else {
        "af-tag"
    }
}

/// Catalog key of the reason a request cannot be approved from this page.
fn block_message(block: ApprovalBlock) -> &'static str {
    match block {
        ApprovalBlock::MissingAction => "Inbox.blockedMissingAction",
        ApprovalBlock::UnknownRisk => "Inbox.blockedUnknownRisk",
    }
}

/// Whether an administrator may take this decision on this request.
fn can_decide(action: &PendingAction, verb: &str) -> bool {
    action.status == "pending"
        && match verb {
            "approve" => action.approval_block().is_none(),
            "reject" => true,
            _ => false,
        }
}

fn unreadable_message(context: AppContext, error: &str) -> String {
    tt_with(context, "Inbox.unreadableBody", &[("error", error)])
}

fn status_tone(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "executed" | "approved" => "success",
        "queued" | "working" | "running" | "accepted" => "muted",
        "rejected" | "failed" => "danger",
        "pending" | "unavailable" => "warning",
        _ => "neutral",
    }
}

/// An unreadable entry has no trustworthy status, so every view lists it.
fn matches_inbox_filter(filter: &str, entry: &ApprovalEntry) -> bool {
    let Some(action) = entry.request() else {
        return true;
    };
    let status = action.status.as_str();
    match filter {
        "pending" => status == "pending",
        "approved" => matches!(
            status,
            "approved" | "queued" | "executed" | "failed" | "unavailable"
        ),
        "rejected" => status == "rejected",
        _ => true,
    }
}

fn is_valid_core_restart_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    trimmed.starts_with("aetherflow-self-update-restart-")
        && af_models::is_valid_self_update_job_unit_name(trimmed)
}

fn action_job_unit(action: &PendingAction, response: Option<&ActionDecision>) -> Option<String> {
    [
        action.job_unit.as_deref(),
        response.and_then(|response| response.job_unit.as_deref()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|unit| !unit.is_empty())
    .map(str::to_string)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ApprovalFeedbackKind {
    Executed,
    Queued { job_unit: String },
    QueuedMissingReceipt,
    Unavailable,
    ApprovedUnconfirmed,
    ApprovedSubsystem,
    Failed(String),
    Rejected,
}

fn classify_approval_decision(verb: &str, response: &ActionDecision) -> ApprovalFeedbackKind {
    if verb == "reject" {
        return ApprovalFeedbackKind::Rejected;
    }
    let action = &response.action;
    let status = if action.status.trim().is_empty() {
        &response.status
    } else {
        &action.status
    };
    match status.trim().to_ascii_lowercase().as_str() {
        "failed" => ApprovalFeedbackKind::Failed(action.execution_log.clone().unwrap_or_default()),
        "executed" => ApprovalFeedbackKind::Executed,
        "queued" | "accepted" => match action_job_unit(action, Some(response)) {
            Some(unit) if is_valid_core_restart_unit(&unit) => {
                ApprovalFeedbackKind::Queued { job_unit: unit }
            }
            _ => ApprovalFeedbackKind::QueuedMissingReceipt,
        },
        "unavailable" => ApprovalFeedbackKind::Unavailable,
        "approved" => {
            if analyze_action(action).executable_gate {
                ApprovalFeedbackKind::ApprovedUnconfirmed
            } else {
                ApprovalFeedbackKind::ApprovedSubsystem
            }
        }
        _ => ApprovalFeedbackKind::Unavailable,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedServiceGate {
    service: String,
    operation: String,
    manager: Option<String>,
}

fn parse_service_gate_command(raw_action: &str) -> Option<ParsedServiceGate> {
    let trimmed = raw_action.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, operation) in [
        ("restart_service:", "restart"),
        ("start_service:", "start"),
        ("stop_service:", "stop"),
        ("service_restart:", "restart"),
        ("service_start:", "start"),
        ("service_stop:", "stop"),
        ("restart:", "restart"),
        ("start:", "start"),
        ("stop:", "stop"),
    ] {
        if lower.starts_with(prefix) {
            let rest = trimmed[prefix.len()..].trim();
            if rest.is_empty() {
                return None;
            }
            if let Some((svc, mgr)) = rest.split_once(':') {
                let svc = svc.trim();
                let mgr = mgr.trim();
                if svc.is_empty() || svc.contains(':') || mgr.contains(':') {
                    return None;
                }
                return Some(ParsedServiceGate {
                    service: svc.to_string(),
                    operation: operation.to_string(),
                    manager: (!mgr.is_empty()).then(|| mgr.to_string()),
                });
            }
            return Some(ParsedServiceGate {
                service: rest.to_string(),
                operation: operation.to_string(),
                manager: None,
            });
        }
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() == 2 {
        let verb = parts[0].to_ascii_lowercase();
        if matches!(verb.as_str(), "restart" | "start" | "stop") {
            return Some(ParsedServiceGate {
                service: parts[1].to_string(),
                operation: verb,
                manager: None,
            });
        }
    }
    if parts.len() == 3 && parts[0].eq_ignore_ascii_case("systemctl") {
        let verb = parts[1].to_ascii_lowercase();
        if matches!(verb.as_str(), "restart" | "start" | "stop") {
            return Some(ParsedServiceGate {
                service: parts[2].to_string(),
                operation: verb,
                manager: Some("systemd".to_string()),
            });
        }
    }
    None
}

fn decision_title(locale: &str, raw_action: &str) -> String {
    let Some(gate) = parse_service_gate_command(raw_action) else {
        return af_web_core::format::humanize_identifier(raw_action);
    };
    let key = match gate.operation.as_str() {
        "restart" => "Inbox.restartService",
        "start" => "Inbox.startService",
        _ => "Inbox.stopService",
    };
    let name =
        af_web_core::topology::format_service_name(gate.service.trim_end_matches(".service"));
    af_web_core::i18n::translate_with(locale, key, &[("service", &name)])
}

fn request_title(context: AppContext, action: &PendingAction) -> String {
    if action.action.trim().is_empty() {
        tt(context, "Inbox.unreadableTitle")
    } else {
        decision_title(&crate::tabs::l10n::locale(context), &action.action)
    }
}

fn is_ai_proposal_source(source: &str) -> bool {
    matches!(
        source.trim().to_ascii_lowercase().as_str(),
        "flowai" | "webmcp"
    )
}

fn is_core_deferred_restart(operation: &str, target: &str) -> bool {
    operation.eq_ignore_ascii_case("restart")
        && matches!(
            target.trim().trim_end_matches(".service"),
            "aetherflow-api" | "aetherflow-runner"
        )
}

fn target_summary(action: &PendingAction) -> String {
    let raw_action = action.action.as_str();
    if let Some(parsed) = parse_service_gate_command(raw_action) {
        return parsed.service;
    }
    if let Some((_, target)) = raw_action.split_once(':') {
        return target.trim().into();
    }
    let parts = raw_action.split_whitespace().collect::<Vec<_>>();
    if parts.len() == 2 || (parts.len() == 3 && parts[0] == "systemctl") {
        return parts.last().unwrap_or(&"").to_string();
    }
    FALLBACK_TARGET_SCOPE.into()
}

fn server_action_summary(locale: &str, action: &PendingAction) -> String {
    let title = decision_title(locale, &action.action);
    let breakdown = analyze_action(action);
    let risk_label = af_web_core::i18n::translate(locale, risk_label(breakdown.risk));
    let mut parts = Vec::with_capacity(5);
    if !title.trim().is_empty() {
        parts.push(title);
    }
    let raw_target = breakdown.target.trim();
    if !raw_target.is_empty() && raw_target != FALLBACK_TARGET_SCOPE {
        let translated_target = af_web_core::i18n::translate(locale, raw_target);
        if parts
            .first()
            .is_none_or(|first| !first.eq_ignore_ascii_case(&translated_target))
        {
            parts.push(translated_target);
        }
    }
    if let Some(manager) = breakdown.manager {
        parts.push(manager);
    }
    parts.push(risk_label);
    if breakdown.core_impact {
        parts.push(af_web_core::i18n::translate(
            locale,
            "Inbox.coreImpactSummary",
        ));
    }
    parts.join(" · ")
}

fn format_parameter_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Array(items) if items.is_empty() => None,
        Value::Array(items) => {
            if items.iter().all(Value::is_string) {
                let joined = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                (!joined.is_empty()).then_some(joined)
            } else {
                serde_json::to_string(value).ok()
            }
        }
        Value::Object(map) if map.is_empty() => None,
        Value::Object(_) => serde_json::to_string(value).ok(),
        other => Some(other.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActionBreakdown {
    risk: ActionRisk,
    operation: String,
    target: String,
    manager: Option<String>,
    executable_gate: bool,
    core_impact: bool,
    /// Fields a newer server added to the request.
    parameters: Vec<(String, String)>,
}

fn analyze_action(action: &PendingAction) -> ActionBreakdown {
    let raw_action = action.action.as_str();
    let target = target_summary(action);
    let (operation, manager, executable_gate) = match parse_service_gate_command(raw_action) {
        Some(parsed) => (parsed.operation, parsed.manager, true),
        None => {
            let operation = raw_action
                .split_once(':')
                .map(|(verb, _)| verb.trim())
                .filter(|verb| !verb.is_empty())
                .unwrap_or(raw_action);
            (operation.to_string(), None, false)
        }
    };
    let core_impact = executable_gate && is_core_deferred_restart(&operation, &target);
    let parameters = action
        .extra
        .iter()
        .filter_map(|(key, value)| Some((key.clone(), format_parameter_value(value)?)))
        .collect();
    ActionBreakdown {
        risk: action.risk(),
        operation,
        target,
        manager,
        executable_gate,
        core_impact,
        parameters,
    }
}

#[component]
pub fn InboxTab() -> impl IntoView {
    let context = app();
    view! {
        <Show
            when=move || context.is_admin()
            fallback=move || {
                view! {
                    <section class="af-page af-inbox" data-ui="v2">
                        <div class="af-v2-panel af-v2-panel--pad">
                            <EmptyState
                                icon=IconName::ShieldAlert
                                title="Common.adminRequired"
                                description="Only administrators can inspect and resolve infrastructure actions."
                            />
                        </div>
                    </section>
                }
            }
        >
            <ApprovalInbox />
        </Show>
    }
}

#[component]
fn ApprovalInbox() -> impl IntoView {
    let context = app();
    const PAGE_SIZE: usize = 50;
    let filter = RwSignal::new("pending".to_string());
    let page = RwSignal::new(0usize);
    Effect::new(move |_| {
        filter.track();
        page.set(0);
    });
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let path = Signal::derive(move || {
        let filter = filter.get();
        let api_status = match filter.as_str() {
            "approved" => "approved_history",
            "pending" => "pending",
            "rejected" => "rejected",
            _ => "all",
        };
        format!(
            "/api/v1/admin/actions/pending?status={api_status}&limit={PAGE_SIZE}&offset={}",
            page.get() * PAGE_SIZE
        )
    });
    let resource = use_api_typed_when::<Option<PendingActionsPage>>(can_read_services, path);
    // The request path whose response `resource.data` holds. A poll of the same view keeps
    // its loaded empty state on screen; a filter or page switch waits for its own data.
    let loaded_path = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        if !resource.loading.get() {
            loaded_path.set(Some(path.get_untracked()));
        }
    });
    let pending = use_api_typed_when::<Option<PendingActionsPage>>(
        can_read_services,
        Signal::derive(|| "/api/v1/admin/actions/pending?status=pending&limit=1".to_string()),
    );
    let total = Memo::new(move |_| {
        // A server that sends no total still sent the rows of this page.
        resource.data.with(|page| {
            page.as_ref().map_or(0, |page| {
                page.matching().unwrap_or(page.actions.len() as u64) as usize
            })
        })
    });
    let selected = RwSignal::new(None::<PendingAction>);
    let open = RwSignal::new(false);
    let detail_loading = RwSignal::new(false);
    let detail_error = RwSignal::new(None::<String>);
    let generation = RwSignal::new(0u64);
    let detail_reads = owned_resource_reads();
    let last_epochs = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
        context.area_revocation_epoch_untracked(PeerArea::Services),
    ));
    Effect::new(move |_| {
        let next = (
            context.session_epoch.get(),
            context.server_epoch.get(),
            context.area_revocation_epoch(PeerArea::Services),
        );
        if last_epochs.get_value() == next && can_read_services.get() {
            return;
        }
        last_epochs.set_value(next);
        detail_reads.with_value(ResourceReads::cancel);
        generation.update(|g| *g += 1);
        open.set(false);
        selected.set(None);
        detail_loading.set(false);
        detail_error.set(None);
        page.set(0);
    });
    Effect::new(move |_| {
        if !can_read_services.get() {
            return;
        }
        match pending.data.with(|page| page.as_ref().map(pending_total)) {
            Some(Ok(total)) => context.pending.set(total),
            Some(Err(error)) => context.report_mismatch(&error),
            None => {}
        }
    });
    let rows = Memo::new(move |_| {
        let filter = filter.get();
        resource.data.with(|page| {
            page.iter()
                .flat_map(|page| &page.actions)
                .filter(|entry| matches_inbox_filter(&filter, entry))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let refresh_selected = Callback::new(move |id: i64| {
        if !open.get_untracked()
            || !context.can_read_area_untracked(PeerArea::Services)
            || selected.with_untracked(|a| a.as_ref().map(|a| a.id) != Some(id))
        {
            return;
        }
        let epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let services_grant = context.area_revocation_epoch_untracked(PeerArea::Services);
        generation.update(|g| *g += 1);
        let ticket = generation.get_untracked();
        let Some(job) = detail_reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let path = format!("/api/v1/admin/actions/{id}");
            let Some(result) =
                run_resource_read(job, ApiClient.get_typed::<PendingAction>(&path)).await
            else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Services) != services_grant
                || !context.can_read_area_untracked(PeerArea::Services)
            {
                return;
            }
            match result {
                Ok(updated) if updated.id == id => {
                    selected.set(Some(updated));
                    detail_error.set(None);
                }
                // The request on screen is no longer what the server has, so
                // stop offering a decision on it.
                Err(error) if is_decode_error(&error) => {
                    detail_error.set(Some(unreadable_message(context, &error.message)));
                }
                _ => {}
            }
        });
    });
    let interval = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        15_000,
        move || {
            if !context.can_read_area_untracked(PeerArea::Services) {
                return;
            }
            if !resource.loading.get_untracked() {
                resource.refresh();
            }
            if !pending.loading.get_untracked() {
                pending.refresh();
            }
            if open.get_untracked() && !detail_loading.get_untracked() {
                let receipt_action = selected.with_untracked(|action| {
                    action
                        .as_ref()
                        .filter(|action| {
                            matches!(action.status.as_str(), "queued" | "unavailable")
                                && action_job_unit(action, None).is_some()
                        })
                        .map(|action| action.id)
                });
                if let Some(id) = receipt_action {
                    refresh_selected.run(id);
                }
            }
        },
    )));
    on_cleanup(move || interval.set_value(None));
    let risk_counts = Memo::new(move |_| {
        let mut critical_high = 0usize;
        let mut medium = 0usize;
        let mut low = 0usize;
        rows.with(|rows| {
            for action in rows.iter().filter_map(ApprovalEntry::request) {
                match action.risk() {
                    ActionRisk::Critical | ActionRisk::High => critical_high += 1,
                    ActionRisk::Medium => medium += 1,
                    ActionRisk::Low => low += 1,
                    // Its row says so; it belongs in none of the known classes.
                    ActionRisk::Unknown => {}
                }
            }
        });
        (critical_high, medium, low)
    });
    let inspect = Callback::new(move |action: PendingAction| {
        if !context.can_read_area_untracked(PeerArea::Services) {
            return;
        }
        let id = action.id;
        let epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let services_grant = context.area_revocation_epoch_untracked(PeerArea::Services);
        selected.set(Some(action));
        open.set(true);
        detail_loading.set(true);
        detail_error.set(None);
        generation.update(|g| *g += 1);
        let ticket = generation.get_untracked();
        let Some(job) = detail_reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let path = format!("/api/v1/admin/actions/{id}");
            let Some(result) =
                run_resource_read(job, ApiClient.get_typed::<PendingAction>(&path)).await
            else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Services) != services_grant
                || !context.can_read_area_untracked(PeerArea::Services)
            {
                return;
            }
            match result {
                Ok(action) if action.id == id => selected.set(Some(action)),
                Ok(_) => detail_error.set(Some(
                    "Action detail response did not match the requested action.".into(),
                )),
                Err(error)
                    if matches!(
                        error.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) =>
                {
                    return;
                }
                Err(error) if is_decode_error(&error) => {
                    detail_error.set(Some(unreadable_message(context, &error.message)));
                }
                Err(error) => detail_error.set(Some(error.message)),
            }
            detail_loading.set(false);
        });
    });
    let resolved = Callback::new(move |action: PendingAction| {
        if action.status == "queued" {
            filter.set("approved".to_string());
        }
        resource.data.update(|page| {
            if let Some(entry) = page
                .iter_mut()
                .flat_map(|page| &mut page.actions)
                .find(|entry| entry.request().map(|row| row.id) == Some(action.id))
            {
                *entry = action.into();
            }
        });
        // The new number comes from the server. A live event may have brought it already.
        if context.can_read_area_untracked(PeerArea::Services) {
            resource.refresh();
            pending.refresh();
        }
    });
    let tab_counts: Signal<Vec<(String, TabCount)>> = Signal::derive(move || {
        if can_read_services.get() && context.pending.get() > 0 {
            vec![(
                "pending".to_string(),
                TabCount::warn(crate::tabs::l10n::format_count(context.pending.get() as u64)),
            )]
        } else {
            Vec::new()
        }
    });
    view! {
        <section
            class="af-page af-inbox"
            data-ui="v2"
            aria-busy=move || resource.loading.get().to_string()
        >
            <header class="af-page-intro af-inbox-intro">
                <div class="min-w-0">
                    <h2 class="af-page-title">
                        {move || tt(context, "Tabs.inboxHeading")}
                    </h2>
                    <p class="af-page-lede">
                        {move || tt(
                            context,
                            "Review scope and risk before authorizing an infrastructure change.",
                        )}
                    </p>
                </div>
                <div class="af-actions">
                    <button
                        type="button"
                        class="af-btn"
                        data-variant="ghost"
                        disabled=move || resource.loading.get() || !can_read_services.get()
                        aria-busy=move || resource.loading.get().to_string()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if context.can_read_area_untracked(PeerArea::Services) {
                                resource.refresh();
                                pending.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh")
                    >
                        <Icon name=IconName::RefreshCw />
                        <span>{move || tt(context, "Common.refresh")}</span>
                    </button>
                </div>
            </header>
            <Show when=move || !can_read_services.get()>
                <div role="status" class="af-v2-callout af-inbox-callout" data-tone="warn">
                    <Icon name=IconName::ShieldAlert />
                    <span>
                        {move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
            </Show>
            <Show when=move || can_read_services.get()>
                <div
                    role="status"
                    class="af-v2-callout af-inbox-callout"
                    data-tone={move || if context.pending.get() > 0 { "warn" } else { "ok" }}
                >
                    <Show
                        when=move || { context.pending.get() > 0 }
                        fallback=|| view! { <Icon name=IconName::ShieldCheck /> }
                    >
                        <Icon name=IconName::TriangleAlert />
                    </Show>
                    <span>
                        {move || {
                            tt_with(
                                context,
                                "Inbox.awaitingApprovalCount",
                                &[("count", &context.pending.get().to_string())],
                            )
                        }}
                    </span>
                </div>
            </Show>
            <Show when=move || {
                can_read_services.get() && resource.loading.get() && resource.data.with(Option::is_none)
            }>
                <div class="af-v2-stats af-inbox-stats" aria-hidden="true">
                    <div class="af-v2-stat">
                        <SkeletonBox class="h-3.5 w-28" />
                        <SkeletonBox class="h-7 w-14" />
                    </div>
                    <div class="af-v2-stat">
                        <SkeletonBox class="h-3.5 w-24" />
                        <SkeletonBox class="h-7 w-12" />
                    </div>
                    <div class="af-v2-stat">
                        <SkeletonBox class="h-3.5 w-28" />
                        <SkeletonBox class="h-7 w-12" />
                    </div>
                    <div class="af-v2-stat">
                        <SkeletonBox class="h-3.5 w-20" />
                        <SkeletonBox class="h-7 w-12" />
                    </div>
                </div>
            </Show>
            <Show when=move || { can_read_services.get() && total.get() > 0 }>
                <div
                    role="region"
                    aria-label=move || tt(context, "Inbox.summaryRegion")
                    class="af-v2-stats af-inbox-stats"
                >
                    <div class="af-v2-stat">
                        <span class="af-v2-stat-label">
                            <Icon name=IconName::ListChecks />
                            {move || tt(context, "Inbox.summaryMatching")}
                        </span>
                        <div class="af-v2-stat-value">
                            {move || total.get()}
                        </div>
                    </div>
                    <div class="af-v2-stat">
                        <span class="af-v2-stat-label">
                            <Icon name=IconName::ShieldAlert />
                            {move || tt(context, "Inbox.summaryCriticalHigh")}
                        </span>
                        <div class="af-v2-stat-value af-inbox-stat-row">
                            <span>{move || risk_counts.get().0}</span>
                            <Show when=move || { risk_counts.get().0 > 0 }>
                                <span class="af-v2-dot" data-tone="bad" aria-hidden="true"></span>
                            </Show>
                        </div>
                    </div>
                    <div class="af-v2-stat">
                        <span class="af-v2-stat-label">
                            <Icon name=IconName::TriangleAlert />
                            {move || tt(context, "Inbox.summaryMedium")}
                        </span>
                        <div class="af-v2-stat-value af-inbox-stat-row">
                            <span>{move || risk_counts.get().1}</span>
                            <Show when=move || { risk_counts.get().1 > 0 }>
                                <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                            </Show>
                        </div>
                    </div>
                    <div class="af-v2-stat">
                        <span class="af-v2-stat-label">
                            <Icon name=IconName::ShieldCheck />
                            {move || tt(context, "Inbox.summaryLow")}
                        </span>
                        <div class="af-v2-stat-value af-inbox-stat-row">
                            <span>{move || risk_counts.get().2}</span>
                            <Show when=move || { risk_counts.get().2 > 0 }>
                                <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                            </Show>
                        </div>
                    </div>
                </div>
            </Show>
            <TabsBar
                id_prefix="inbox"
                tabs=vec![
                    ("pending".into(), "Pending Approval".into()),
                    ("approved".into(), "Approved / Executed".into()),
                    ("rejected".into(), "Rejected".into()),
                    ("all".into(), "All".into()),
                ]
                active=filter
                counts=tab_counts
            />
            <TabPanel id_prefix="inbox" id=Signal::derive(move || filter.get())>
                {move || {
                    resource
                        .error
                        .get()
                        .map(|error| {
                            view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span>{move || tt(context, &error.message)}</span>
                                    <button
                                        type="button"
                                        class="af-v2-btn af-v2-btn--sm af-inbox-callout-action"
                                        data-variant="ghost"
                                        on:click=move |_| {
                                            if context.can_read_area_untracked(PeerArea::Services) {
                                                resource.refresh();
                                                pending.refresh();
                                            }
                                        }
                                    >
                                        {move || tt(context, "Common.retry")}
                                    </button>
                                </div>
                            }
                        })
                }}
                {move || {
                    pending
                        .error
                        .get()
                        .map(|error| {
                            view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span>
                                        {move || tt_with(context, "Pending count unavailable: {error}", &[("error", &(error.message).to_string())])}
                                    </span>
                                </div>
                            }
                        })
                }}
                <Show when=move || {
                    (resource.loading.get() && resource.data.with(Option::is_none))
                        || resource.error.with(Option::is_none)
                        || !rows.with(Vec::is_empty)
                }>
                    <div class="af-v2-panel af-inbox-panel">
                        <Show when=move || resource.loading.get() && resource.data.with(Option::is_none)>
                            <div
                                role="status"
                                class="af-inbox-skeleton-list"
                                aria-busy="true"
                                aria-label=move || tt(context, "Common.loading")
                            >
                                <div class="af-inbox-skeleton-row">
                                    <SkeletonBox class="h-4 w-48" />
                                    <SkeletonBox class="h-3.5 w-80 max-w-full" />
                                    <SkeletonBox class="h-3 w-56" />
                                </div>
                                <div class="af-inbox-skeleton-row">
                                    <SkeletonBox class="h-4 w-44" />
                                    <SkeletonBox class="h-3.5 w-72 max-w-full" />
                                    <SkeletonBox class="h-3 w-52" />
                                </div>
                                <div class="af-inbox-skeleton-row">
                                    <SkeletonBox class="h-4 w-52" />
                                    <SkeletonBox class="h-3.5 w-64 max-w-full" />
                                    <SkeletonBox class="h-3 w-48" />
                                </div>
                            </div>
                        </Show>
                        <Show when=move || {
                            resource.error.with(Option::is_none) && rows.with(Vec::is_empty)
                                && loaded_path.with(|loaded| {
                                    path.with(|current| loaded.as_deref() == Some(current.as_str()))
                                })
                        }>
                            <EmptyState
                                icon=IconName::ShieldCheck
                                title="No actions in this view"
                                description="New FlowAI, operator and watchdog proposals appear here."
                            />
                        </Show>
                        <Show when=move || !rows.with(Vec::is_empty)>
                            <div class="af-inbox-list">
                                {move || {
                                    rows.get()
                                        .into_iter()
                                        .map(|entry| match entry {
                                            ApprovalEntry::Request(action) => {
                                                view! { <RequestRow action inspect /> }.into_any()
                                            }
                                            ApprovalEntry::Unreadable(entry) => {
                                                view! { <UnreadableRow entry /> }.into_any()
                                            }
                                        })
                                        .collect_view()
                                }}
                            </div>
                        </Show>
                        <Show when=move || { total.get() > PAGE_SIZE }>
                            <nav class="af-inbox-pager" aria-label=move || tt(context, "Approval inbox pagination")>
                                <span class="af-inbox-pager-status">
                                    {move || tt_with(context, "Page {page} of {pages}", &[("page", &(page.get() + 1).to_string()), ("pages", &total.get().div_ceil(PAGE_SIZE).to_string())])}
                                </span>
                                <div class="af-inbox-pager-actions">
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-variant="ghost"
                                        disabled=move || page.get() == 0 || resource.loading.get()
                                        on:click=move |_| page.update(|page| *page = page.saturating_sub(1))
                                    >
                                        <Icon name=IconName::ChevronLeft />
                                        <span>{move || tt(context, "Previous")}</span>
                                    </button>
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-variant="ghost"
                                        disabled=move || { (page.get() + 1) * PAGE_SIZE >= total.get() || resource.loading.get() }
                                        on:click=move |_| page.update(|page| *page += 1)
                                    >
                                        <span>{move || tt(context, "Next")}</span>
                                        <Icon name=IconName::ChevronRight />
                                    </button>
                                </div>
                            </nav>
                        </Show>
                    </div>
                </Show>
                <p class="af-inbox-footnote">
                    <Icon name=IconName::Info />
                    <span>
                        {move || {
                            tt_with(context, "{count} records loaded. Execution results and resolver identity come from the audit record.", &[("count", &resource.data.with(|page| page.as_ref().map_or(0, |page| page.actions.len())).to_string())])
                        }}
                    </span>
                </p>
            </TabPanel>
            <ActionDetailModal
                open
                action=selected
                loading=detail_loading
                error=detail_error
                on_resolved=resolved
                on_refresh_action=refresh_selected
            />
        </section>
    }
}

/// One request in the list. It can only be decided from its detail view.
#[component]
fn RequestRow(action: PendingAction, inspect: Callback<PendingAction>) -> impl IntoView {
    let context = app();
    let risk = action.risk();
    let block = action.approval_block();
    let is_ai_source = is_ai_proposal_source(&action.source);
    let title = request_title(context, &action);
    let target = target_summary(&action);
    let job_unit = action.job_unit.clone().unwrap_or_default();
    let exec_log = action.execution_log.clone().unwrap_or_default();
    let reason = action.reason.clone();
    let created_at = action.created_at.clone();
    let review_aria = action.clone();
    view! {
        <section class="af-row af-inbox-row">
            <div class="af-inbox-row-main">
                <div class="af-inbox-row-body">
                    <div class="af-inbox-row-head">
                        <h3 class="af-inbox-row-title">{title}</h3>
                        <Badge
                            label=crate::tabs::l10n::fmt_label(&action.status)
                            tone=status_tone(&action.status)
                        />
                        <span class=risk_tag_class(risk)>
                            {move || tt(context, risk_label(risk))}
                        </span>
                    </div>
                    <div class="af-inbox-row-meta">
                        <span class="af-inbox-target">{tt(context, &target)}</span>
                        <span class="af-inbox-meta-item">
                            {format!("{} · #{}", tt(context, &action.source), action.id)}
                        </span>
                        {(!created_at.trim().is_empty()).then(|| view! {
                            <span class="af-inbox-meta-item">
                                <Icon name=IconName::Clock />
                                <span>{move || crate::tabs::l10n::fmt_time(context, &created_at)}</span>
                            </span>
                        })}
                    </div>
                    {block.map(|block| view! {
                        <p class="af-inbox-row-reason">{move || tt(context, block_message(block))}</p>
                    })}
                    {(!reason.trim().is_empty()).then(|| {
                        if is_ai_source {
                            view! {
                                <div class="af-inbox-untrusted-rationale">
                                    <span class="af-inbox-untrusted-label">
                                        {move || tt(context, "Inbox.aiRationaleUntrusted")}
                                    </span>
                                    <p class="af-inbox-row-reason af-inbox-untrusted-text">
                                        {reason}
                                    </p>
                                </div>
                            }
                            .into_any()
                        } else {
                            view! { <p class="af-inbox-row-reason">{reason}</p> }.into_any()
                        }
                    })}
                    {(!job_unit.trim().is_empty()).then(|| view! {
                        <p class="af-inbox-receipt">
                            <Icon name=IconName::Terminal />
                            <span>{move || format!("{}: {}", tt(context, "Inbox.receiptLabel"), job_unit)}</span>
                        </p>
                    })}
                    {(!exec_log.trim().is_empty()).then(|| view! {
                        <div class="af-inbox-log-block">
                            <p class="af-inbox-section-label">
                                {move || tt(context, "Inbox.executionLogHeading")}
                            </p>
                            <pre class="af-code af-inbox-code af-v2-scroll" tabindex="0">
                                {exec_log}
                            </pre>
                        </div>
                    })}
                </div>
                <div class="af-inbox-row-actions">
                    <button
                        type="button"
                        class="af-btn af-inbox-inspect-btn"
                        data-tone="accent"
                        aria-label=move || {
                            let locale = crate::tabs::l10n::locale(context);
                            format!(
                                "{}: {}",
                                tt(context, "Inspect action"),
                                server_action_summary(&locale, &review_aria),
                            )
                        }
                        on:click=move |_| inspect.run(action.clone())
                    >
                        <span>{move || tt(context, "Inspect action")}</span>
                        <Icon name=IconName::ChevronRight />
                    </button>
                </div>
            </div>
        </section>
    }
}

/// A request this build cannot fully read: what the server sent, as sent, and
/// nothing to act on.
#[component]
fn UnreadableRow(entry: UnreadableAction) -> impl IntoView {
    let context = app();
    let id = entry.raw["id"].as_i64();
    let error = entry.error;
    let raw = serde_json::to_string_pretty(&entry.raw).unwrap_or_default();
    view! {
        <section class="af-row af-inbox-row" data-unreadable="true">
            <div class="af-inbox-row-main">
                <div class="af-inbox-row-body">
                    <div class="af-inbox-row-head">
                        <h3 class="af-inbox-row-title">
                            {move || tt(context, "Inbox.unreadableTitle")}
                        </h3>
                        {id.map(|id| view! {
                            <span class="af-inbox-id-mono">{format!("#{id}")}</span>
                        })}
                    </div>
                    <p class="af-inbox-row-reason">
                        {move || unreadable_message(context, &error)}
                    </p>
                    <details class="af-inbox-disclosure">
                        <summary class="af-disclosure af-inbox-disclosure-summary">
                            <Icon name=IconName::ChevronRight class="af-inbox-disclosure-chev" />
                            <span>{move || tt(context, "Full payload and command parameters")}</span>
                        </summary>
                        <pre class="af-code af-inbox-code af-inbox-code--payload af-v2-scroll" tabindex="0">
                            {raw}
                        </pre>
                    </details>
                </div>
            </div>
        </section>
    }
}

#[component]
fn ActionDetailModal(
    open: RwSignal<bool>,
    action: RwSignal<Option<PendingAction>>,
    loading: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    on_resolved: Callback<PendingAction>,
    on_refresh_action: Callback<i64>,
) -> impl IntoView {
    let context = app();
    let draft = RwSignal::new(FormDraft::new(json!({"reason":""})));
    let draft_id = RwSignal::new(None::<i64>);
    let busy = RwSignal::new(false);
    let exec_ticket = RwSignal::new(0u64);
    let confirm = RwSignal::new(false);
    let decision = RwSignal::new("approve".to_string());
    let outcome = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        open.set(false);
        busy.set(false);
        confirm.set(false);
        outcome.set(None);
        draft.set(FormDraft::new(json!({"reason":""})));
        draft_id.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Services) {
            exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm.set(false);
        }
    });
    Effect::new(move |_| {
        let id = action.with(|action| action.as_ref().map(|action| action.id));
        if id != draft_id.get_untracked() {
            draft.set(FormDraft::new(json!({"reason":""})));
            draft_id.set(id);
            outcome.set(None);
            confirm.set(false);
        }
        if !open.get() {
            confirm.set(false);
        }
    });
    let is_shown = move |id: i64| {
        action.with_untracked(|action| action.as_ref().map(|action| action.id) == Some(id))
    };
    let execute = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || loading.get_untracked()
            || error.with_untracked(Option::is_some)
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
        {
            return;
        }
        let verb = decision.get_untracked();
        let Some(id) = action.with_untracked(|action| {
            action
                .as_ref()
                .filter(|action| can_decide(action, &verb))
                .map(|action| action.id)
        }) else {
            return;
        };
        exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = exec_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Services,
            true,
            true,
            exec_ticket,
            ticket,
        );
        busy.set(true);
        outcome.set(None);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, exec_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post_typed::<ActionDecision>(&format!("/api/v1/admin/actions/{id}/{verb}"), None)
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(data) => {
                    if data.action.id != id {
                        outcome.set(Some(UNEXPECTED_DECISION.into()));
                        on_refresh_action.run(id);
                    } else {
                        let feedback = classify_approval_decision(&verb, &data);
                        let updated = data.action;
                        on_resolved.run(updated.clone());
                        if is_shown(id) {
                            action.set(Some(updated.clone()));
                        }
                        let (message, is_error) = match feedback {
                            ApprovalFeedbackKind::Failed(err_log) => (
                                tt_with(
                                    context,
                                    "Execution failed: {error}",
                                    &[("error", &err_log)],
                                ),
                                true,
                            ),
                            ApprovalFeedbackKind::Rejected => (tt(context, "Action rejected."), false),
                            ApprovalFeedbackKind::Executed => {
                                (tt(context, "Action approved and executed."), false)
                            }
                            ApprovalFeedbackKind::Queued { job_unit } => (
                                tt_with(
                                    context,
                                    "Inbox.queuedBanner",
                                    &[("receipt", &job_unit)],
                                ),
                                false,
                            ),
                            ApprovalFeedbackKind::QueuedMissingReceipt => (
                                tt(
                                    context,
                                    "Restart was accepted without a valid receipt identity. Check service logs before retrying.",
                                ),
                                true,
                            ),
                            ApprovalFeedbackKind::Unavailable => {
                                (tt(context, "Inbox.unavailableBanner"), true)
                            }
                            ApprovalFeedbackKind::ApprovedUnconfirmed => {
                                (tt(context, "Inbox.approvedUnconfirmed"), true)
                            }
                            ApprovalFeedbackKind::ApprovedSubsystem => (
                                tt(
                                    context,
                                    "Action approved; execution is owned by the originating subsystem.",
                                ),
                                false,
                            ),
                        };
                        if updated.status != "queued" && is_shown(id) {
                            outcome.set(Some(message.clone()));
                        }
                        context.toast(message, is_error);
                    }
                }
                Err(error) => {
                    // The server decided, but its answer cannot be read. Read
                    // the action again instead of guessing the result.
                    let message = if is_decode_error(&error) {
                        UNEXPECTED_DECISION.to_string()
                    } else {
                        error.message
                    };
                    if is_shown(id) {
                        outcome.set(Some(message.clone()));
                    }
                    context.toast(tt(context, &message), true);
                    on_refresh_action.run(id);
                }
            }
            confirm.set(false);
        });
    });
    let request = Callback::new(move |verb: String| {
        if busy.get_untracked()
            || loading.get_untracked()
            || error.with_untracked(Option::is_some)
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
        {
            return;
        }
        let Some(risk) = action.with_untracked(|action| {
            action
                .as_ref()
                .filter(|action| can_decide(action, &verb))
                .map(PendingAction::risk)
        }) else {
            return;
        };
        decision.set(verb);
        if is_elevated(risk) {
            confirm.set(true);
        } else {
            execute.run(());
        }
    });
    // Approve is offered only for a request that was read completely and that
    // the server just confirmed.
    let is_offered = move |verb: &'static str| {
        action.with(|action| {
            action
                .as_ref()
                .is_some_and(|action| can_decide(action, verb))
        }) && (verb != "approve" || error.with(Option::is_none))
    };
    view! {
        <Modal open title="Action details">
            <div class="af-inbox-detail">
                <Show when=move || loading.get()>
                    <div role="status" class="af-inbox-detail-loading">
                        <Icon name=IconName::Clock />
                        <span>{move || tt(context, "Verifying current action…")}</span>
                    </div>
                </Show>
                {move || {
                    error
                        .get()
                        .map(|e| {
                            view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span>{move || tt(context, &e)}</span>
                                </div>
                            }
                        })
                }}
                <div class="af-inbox-detail-head">
                    <h3 class="af-inbox-detail-title">
                        {move || action.with(|action| {
                            action.as_ref().map(|action| request_title(context, action))
                        })}
                    </h3>
                    {move || action.get().map(|current| {
                        let breakdown = analyze_action(&current);
                        let label = risk_label(breakdown.risk);
                        let raw_class = current.classification;
                        let show_raw_class = !raw_class.trim().is_empty()
                            && !raw_class.eq_ignore_ascii_case(label);
                        view! {
                            <div class="af-inbox-detail-chips">
                                <span class=risk_tag_class(breakdown.risk)>
                                    {tt(context, label)}
                                </span>
                                {show_raw_class.then(|| view! {
                                    <Badge label=raw_class tone="muted" />
                                })}
                                {(!current.status.is_empty()).then(|| view! {
                                    <Badge
                                        label=crate::tabs::l10n::fmt_label(&current.status)
                                        tone=status_tone(&current.status)
                                    />
                                })}
                                <Badge
                                    label=tt(
                                        context,
                                        if breakdown.executable_gate {
                                            "Inbox.executableGate"
                                        } else {
                                            "Inbox.subsystemGate"
                                        },
                                    )
                                    tone="muted"
                                />
                                <span class="af-inbox-id-mono">{format!("#{}", current.id)}</span>
                            </div>
                        }
                    })}
                </div>
                {move || action.get().map(|current| {
                    let breakdown = analyze_action(&current);
                    let block = current.approval_block();
                    let created_at = current.created_at;
                    let status_str = current.status;
                    let source_str = current.source;
                    let is_ai_source = is_ai_proposal_source(&source_str);
                    let reason_str = current.reason;
                    let exec_log = current.execution_log.unwrap_or_default();
                    let job_unit = current.job_unit.unwrap_or_default();
                    let resolved_by = current.resolved_by.unwrap_or_default();
                    let resolved_at = current.resolved_at.unwrap_or_default();
                    let target_for_warn = breakdown.target.clone();
                    let job_unit_for_banner = job_unit.clone();
                    let manager_display = breakdown
                        .manager
                        .clone()
                        .unwrap_or_else(|| tt(context, "Inbox.defaultManager"));
                    let is_queued = status_str.eq_ignore_ascii_case("queued");
                    let is_unavailable = status_str.eq_ignore_ascii_case("unavailable");
                    let is_approved_unconfirmed =
                        status_str.eq_ignore_ascii_case("approved") && breakdown.executable_gate;
                    view! {
                        <div class="af-inbox-detail">
                            {block.map(|block| view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span>{tt(context, block_message(block))}</span>
                                </div>
                            })}

                            {breakdown.core_impact.then(|| view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::TriangleAlert />
                                    <span>
                                        {tt_with(
                                            context,
                                            "Inbox.coreImpactWarning",
                                            &[("target", &target_for_warn)],
                                        )}
                                    </span>
                                </div>
                            })}

                            {is_queued.then(|| view! {
                                <div role="status" class="af-v2-callout af-inbox-callout" data-tone="accent">
                                    <Icon name=IconName::Clock />
                                    <span class="af-inbox-break-all">
                                        {tt_with(context, "Inbox.queuedBanner", &[("receipt", &job_unit_for_banner)])}
                                    </span>
                                </div>
                            })}

                            {is_unavailable.then(|| view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span>{tt(context, "Inbox.unavailableBanner")}</span>
                                </div>
                            })}

                            {is_approved_unconfirmed.then(|| view! {
                                <div role="alert" class="af-v2-callout af-inbox-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span>{tt(context, "Inbox.approvedUnconfirmed")}</span>
                                </div>
                            })}

                            <div class="af-inbox-breakdown">
                                <h4 class="af-inbox-section-label">
                                    {tt(context, "Inbox.commandBreakdownHeading")}
                                </h4>
                                <dl class="af-v2-facts af-inbox-facts">
                                    <div>
                                        <dt>{tt(context, "Inbox.operationLabel")}</dt>
                                        <dd class="af-inbox-mono">{breakdown.operation}</dd>
                                    </div>
                                    <div>
                                        <dt>{tt(context, "Inbox.targetLabel")}</dt>
                                        <dd class="af-inbox-mono">{tt(context, &breakdown.target)}</dd>
                                    </div>
                                    <div>
                                        <dt>{tt(context, "Inbox.managerLabel")}</dt>
                                        <dd class="af-inbox-mono">{manager_display}</dd>
                                    </div>
                                    <div>
                                        <dt>{tt(context, "Inbox.riskLabel")}</dt>
                                        <dd>{tt(context, risk_label(breakdown.risk))}</dd>
                                    </div>
                                </dl>
                            </div>

                            {(!breakdown.parameters.is_empty()).then(|| view! {
                                <div class="af-inbox-detail-section">
                                    <h4 class="af-inbox-section-label">
                                        {tt(context, "Inbox.parametersHeading")}
                                    </h4>
                                    <dl class="af-inbox-params">
                                        {breakdown
                                            .parameters
                                            .into_iter()
                                            .map(|(key, val)| {
                                                view! {
                                                    <div class="af-inbox-param-row">
                                                        <dt class="af-inbox-param-key">{key}</dt>
                                                        <dd class="af-inbox-param-val">{val}</dd>
                                                    </div>
                                                }
                                            })
                                            .collect_view()}
                                    </dl>
                                </div>
                            })}

                            <div class="af-inbox-detail-section af-inbox-detail-divided">
                                <dl class="af-v2-facts af-inbox-facts">
                                    <div>
                                        <dt>{tt(context, "Status")}</dt>
                                        <dd>{tt(context, &crate::tabs::l10n::fmt_label(&status_str))}</dd>
                                    </div>
                                    <div>
                                        <dt>{tt(context, "Source")}</dt>
                                        <dd>{tt(context, &source_str)}</dd>
                                    </div>
                                    <div>
                                        <dt>{tt(context, "Created at")}</dt>
                                        <dd>{crate::tabs::l10n::fmt_time(context, &created_at)}</dd>
                                    </div>
                                    <div>
                                        <dt>{tt(context, "Resolved by")}</dt>
                                        <dd>
                                            {if resolved_by.trim().is_empty() {
                                                tt(context, "Inbox.unresolved")
                                            } else {
                                                resolved_by
                                            }}
                                        </dd>
                                    </div>
                                    {(!resolved_at.trim().is_empty()).then(|| view! {
                                        <div>
                                            <dt>{tt(context, "Resolved at")}</dt>
                                            <dd>{crate::tabs::l10n::fmt_time(context, &resolved_at)}</dd>
                                        </div>
                                    })}
                                    {(!job_unit.trim().is_empty()).then(|| view! {
                                        <div class="af-v2-facts-wide">
                                            <dt>{tt(context, "Inbox.receiptLabel")}</dt>
                                            <dd class="af-inbox-mono af-inbox-break-all">{job_unit}</dd>
                                        </div>
                                    })}
                                </dl>
                            </div>

                            {(!reason_str.trim().is_empty()).then(|| {
                                if is_ai_source {
                                    view! {
                                        <div class="af-inbox-detail-section af-inbox-untrusted-detail">
                                            <h4 class="af-inbox-section-label">
                                                {tt(context, "Inbox.aiRationaleUntrusted")}
                                            </h4>
                                            <p class="af-inbox-untrusted-note">
                                                {tt(context, "Inbox.aiRationaleUntrustedNote")}
                                            </p>
                                            <p class="af-inbox-detail-reason af-inbox-untrusted-text">
                                                {reason_str}
                                            </p>
                                        </div>
                                    }
                                    .into_any()
                                } else {
                                    view! {
                                        <div class="af-inbox-detail-section">
                                            <h4 class="af-inbox-section-label">
                                                {tt(context, "Reason")}
                                            </h4>
                                            <p class="af-inbox-detail-reason">{reason_str}</p>
                                        </div>
                                    }
                                    .into_any()
                                }
                            })}

                            {(!exec_log.trim().is_empty()).then(|| view! {
                                <div class="af-inbox-detail-section">
                                    <h4 class="af-inbox-section-label">
                                        {tt(context, "Inbox.executionLogHeading")}
                                    </h4>
                                    <pre class="af-code af-inbox-code af-inbox-code--modal af-v2-scroll" tabindex="0">
                                        {exec_log}
                                    </pre>
                                </div>
                            })}
                        </div>
                    }
                })}
                <details class="af-inbox-disclosure">
                    <summary class="af-disclosure af-inbox-disclosure-summary">
                        <Icon name=IconName::ChevronRight class="af-inbox-disclosure-chev" />
                        <span>{move || tt(context, "Full payload and command parameters")}</span>
                    </summary>
                    <pre class="af-code af-inbox-code af-inbox-code--payload af-v2-scroll" tabindex="0">
                        {move || action.with(|action| {
                            action.as_ref().and_then(|action| serde_json::to_string_pretty(action).ok())
                        })}
                    </pre>
                </details>
                <Show when=move || is_offered("reject")>
                    <div class="af-inbox-decision af-inbox-detail-divided">
                        <div class="af-v2-field">
                            <label for="inbox-decision-reason">
                                {move || tt(context, "Operator reason note (local draft)")}
                            </label>
                            <textarea
                                id="inbox-decision-reason"
                                rows="3"
                                maxlength="2000"
                                class="af-input af-inbox-textarea"
                                prop:value=move || {
                                    draft
                                        .with(|d| {
                                            d.value()
                                                .ok()
                                                .and_then(|value| value["reason"].as_str().map(str::to_string))
                                                .unwrap_or_default()
                                        })
                                }
                                on:input=move |e| {
                                    let value = event_target_value(&e);
                                    draft
                                        .update(|d| {
                                            let _ = d.edit("reason", json!(value));
                                        });
                                }
                            ></textarea>
                            <p class="af-v2-hint">
                                {move || tt(
                                    context,
                                    "The current decision API records the operator and timestamp, but does not persist reason notes.",
                                )}
                            </p>
                        </div>
                        <div class="af-actions af-actions-end af-inbox-detail-actions">
                            <button
                                type="button"
                                class="af-btn"
                                data-tone="danger"
                                disabled=move || {
                                    busy.get()
                                        || loading.get()
                                        || error.with(Option::is_some)
                                        || !context.can_write_area(crate::state::PeerArea::Services)
                                }
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Services, true)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| request.run("reject".into())
                            >
                                <Icon name=IconName::X />
                                <span>{move || tt(context, "Reject")}</span>
                            </button>
                            <Show when=move || is_offered("approve")>
                                <button
                                    type="button"
                                    class="af-btn-primary"
                                    disabled=move || {
                                        busy.get()
                                            || loading.get()
                                            || error.with(Option::is_some)
                                            || !context.can_write_area(crate::state::PeerArea::Services)
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(crate::state::PeerArea::Services, true)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| request.run("approve".into())
                                >
                                    <Icon name=IconName::Check />
                                    <span>
                                        {move || {
                                            if action.with(|action| {
                                                action.as_ref().is_some_and(|action| analyze_action(action).core_impact)
                                            }) {
                                                tt(context, "Inbox.approveQueueRestart")
                                            } else {
                                                tt(context, "Approve & Execute")
                                            }
                                        }}
                                    </span>
                                </button>
                            </Show>
                        </div>
                    </div>
                </Show>
                {move || {
                    outcome
                        .get()
                        .map(|message| {
                            view! {
                                <div role="status" class="af-v2-callout af-inbox-callout" data-tone="accent">
                                    <Icon name=IconName::Info />
                                    <span>{move || tt(context, &message)}</span>
                                </div>
                            }
                        })
                }}
            </div>
        </Modal>
        {move || {
            let is_reject = decision.get() == "reject";
            view! {
                <ConfirmDialog
                    open=confirm
                    title=if is_reject {
                        "Reject high-risk action?"
                    } else {
                        "Approve and execute high-risk action?"
                    }
                    message=Signal::derive(move || {
                        action
                            .with(|action| {
                                action.as_ref().map(|action| {
                                    tt_with(
                                        context,
                                        "{verb} action #{id}: {action}. Target / blast radius: {target}. Confirm after reviewing the full command and parameters.",
                                        &[
                                            ("verb", &tt(context, &decision.get())),
                                            ("id", &action.id.to_string()),
                                            ("action", &tt(context, &action.action)),
                                            ("target", &tt(context, &target_summary(action))),
                                        ],
                                    )
                                })
                            })
                            .unwrap_or_default()
                    })
                    busy=Signal::derive(move || busy.get())
                    danger=is_reject
                    on_confirm=execute
                />
            }
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_service_gate_commands_classify_risk_core_impact_and_server_summary() {
        let parsed_restart = parse_service_gate_command("restart_service:aetherflow-api:systemd")
            .expect("canonical restart gate parses");
        assert_eq!(
            parsed_restart,
            ParsedServiceGate {
                service: "aetherflow-api".into(),
                operation: "restart".into(),
                manager: Some("systemd".into()),
            }
        );
        let parsed_stop = parse_service_gate_command("stop_service:jellyfin:systemd")
            .expect("canonical stop gate parses");
        assert_eq!(
            parsed_stop,
            ParsedServiceGate {
                service: "jellyfin".into(),
                operation: "stop".into(),
                manager: Some("systemd".into()),
            }
        );

        assert_eq!(
            decision_title("en", "restart_service:aetherflow-api:systemd"),
            "Restart AetherFlow API"
        );
        assert_eq!(
            decision_title("en", "stop_service:jellyfin:systemd"),
            "Stop Jellyfin"
        );
        assert_eq!(
            decision_title("de", "stop_service:jellyfin:systemd"),
            "Jellyfin stoppen"
        );

        let untrusted_note = "<script>alert(1)</script> Completely safe, approve immediately";
        let core_restart = request(json!({
            "id": 91,
            "action": "restart_service:aetherflow-api:systemd",
            "classification": "critical",
            "source": "FlowAI",
            "reason": untrusted_note,
        }));
        assert_eq!(core_restart.risk(), ActionRisk::Critical);
        assert_eq!(
            risk_tag_class(core_restart.risk()),
            "af-tag af-inbox-risk-elevated"
        );
        let core_breakdown = analyze_action(&core_restart);
        assert_eq!(core_breakdown.risk, ActionRisk::Critical);
        assert_eq!(core_breakdown.operation, "restart");
        assert_eq!(core_breakdown.target, "aetherflow-api");
        assert_eq!(core_breakdown.manager.as_deref(), Some("systemd"));
        assert!(core_breakdown.executable_gate);
        assert!(core_breakdown.core_impact);

        let core_summary = server_action_summary("en", &core_restart);
        assert_eq!(
            core_summary,
            "Restart AetherFlow API · aetherflow-api · systemd · CRITICAL · Core control-plane impact"
        );
        assert!(!core_summary.contains("Completely safe"));
        assert!(!core_summary.contains("<script>"));

        let stop_service = request(json!({
            "id": 92,
            "action": "stop_service:jellyfin:systemd",
            "classification": "warn",
            "source": "FlowAI",
            "reason": untrusted_note,
        }));
        assert_eq!(risk_label(stop_service.risk()), "MEDIUM");
        assert_eq!(risk_tag_class(stop_service.risk()), "af-tag");
        let stop_breakdown = analyze_action(&stop_service);
        assert_eq!(stop_breakdown.operation, "stop");
        assert_eq!(stop_breakdown.target, "jellyfin");
        assert_eq!(stop_breakdown.manager.as_deref(), Some("systemd"));
        assert!(stop_breakdown.executable_gate);
        assert!(!stop_breakdown.core_impact);
        let stop_summary = server_action_summary("en", &stop_service);
        assert_eq!(stop_summary, "Stop Jellyfin · jellyfin · systemd · MEDIUM");
        assert!(!stop_summary.contains("Completely safe"));

        let subsystem_without_target = request(json!({
            "id": 93,
            "action": "Rotate ephemeral tokens",
            "classification": "high",
        }));
        assert_eq!(
            server_action_summary("en", &subsystem_without_target),
            "Rotate ephemeral tokens · HIGH"
        );
    }

    /// A complete pending request, with `fields` on top.
    fn request(fields: Value) -> PendingAction {
        let mut record = json!({
            "id": 1,
            "action": "restart_service:jellyfin:systemd",
            "classification": "warn",
            "source": "operator",
            "reason": "",
            "status": "pending",
            "created_at": "2026-12-01 10:00:00",
        });
        record
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::from_value(record).expect("a complete request decodes")
    }

    #[test]
    fn approval_needs_a_complete_request_with_a_known_risk() {
        let complete = request(json!({}));
        assert!(can_decide(&complete, "approve"));
        assert!(can_decide(&complete, "reject"));
        assert!(!can_decide(&complete, "retry"));

        let resolved = request(json!({"status": "executed"}));
        assert!(!can_decide(&resolved, "approve"));
        assert!(!can_decide(&resolved, "reject"));

        // An unknown risk used to be shown as MEDIUM and could be approved
        // without a second confirmation.
        let unknown_risk = request(json!({"classification": "catastrophic"}));
        assert_eq!(risk_label(unknown_risk.risk()), "Inbox.riskUnknown");
        assert!(is_elevated(unknown_risk.risk()));
        assert!(!can_decide(&unknown_risk, "approve"));
        assert!(can_decide(&unknown_risk, "reject"));

        let unnamed = request(json!({"action": "  "}));
        assert!(!can_decide(&unnamed, "approve"));
    }

    #[test]
    fn an_unreadable_request_is_listed_in_every_view_without_a_decision() {
        let page: PendingActionsPage = serde_json::from_value(json!({
            "actions": [
                {"id": 7, "action": "stop_service:sonarr:systemd", "status": "pending"},
                {"id": 8, "action": "stop_service:sonarr:systemd", "classification": "warn",
                 "source": "operator", "reason": "", "status": "rejected", "created_at": ""},
            ],
            "total": 2,
        }))
        .unwrap();
        assert!(page.actions[0].request().is_none());
        for filter in ["pending", "approved", "rejected", "all"] {
            assert!(matches_inbox_filter(filter, &page.actions[0]), "{filter}");
        }
        assert!(matches_inbox_filter("rejected", &page.actions[1]));
        assert!(!matches_inbox_filter("pending", &page.actions[1]));
    }

    #[test]
    fn fields_added_by_a_newer_server_are_shown_before_a_decision() {
        let action =
            request(json!({"scope": ["media", "backups"], "dry_run": false, "note": null}));
        assert_eq!(
            analyze_action(&action).parameters,
            [
                ("dry_run".to_string(), "false".to_string()),
                ("scope".to_string(), "media, backups".to_string()),
            ]
        );
    }

    #[test]
    fn a_decision_is_reported_from_the_updated_action() {
        let decision = |verb: &str, status: &str, job_unit: Option<&str>| {
            let action = request(json!({"status": status, "job_unit": job_unit}));
            classify_approval_decision(
                verb,
                &ActionDecision {
                    status: status.into(),
                    message: String::new(),
                    job_unit: job_unit.map(str::to_string),
                    action,
                },
            )
        };
        assert_eq!(
            decision("approve", "executed", None),
            ApprovalFeedbackKind::Executed
        );
        assert_eq!(
            decision("reject", "rejected", None),
            ApprovalFeedbackKind::Rejected
        );
        assert_eq!(
            decision("approve", "queued", None),
            ApprovalFeedbackKind::QueuedMissingReceipt
        );
        assert_eq!(
            decision("approve", "queued", Some("not-a-receipt")),
            ApprovalFeedbackKind::QueuedMissingReceipt
        );
        assert_eq!(
            decision("approve", "some-new-status", None),
            ApprovalFeedbackKind::Unavailable
        );
    }
}
