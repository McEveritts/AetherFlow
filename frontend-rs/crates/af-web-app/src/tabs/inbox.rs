//! Explicit human decisions; the backend owns execution and audit timestamps.
use super::contracts::{use_api_typed_when, PendingCount};
use crate::state::{
    app, owned_resource_reads, run_resource_read, use_api_when, PeerArea, ResourceReads,
};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{Badge, ConfirmDialog, EmptyState, Modal, TabPanel, TabsBar};
use af_web_core::{api::ApiClient, draft::FormDraft};
use af_web_ui::{Icon, IconName, SkeletonBox, TabCount};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use wasm_bindgen_futures::spawn_local;

const ENVELOPE_KEYS: &[&str] = &[
    "id",
    "action",
    "status",
    "source",
    "reason",
    "risk_level",
    "riskLevel",
    "classification",
    "created_at",
    "resolved_at",
    "resolved_by",
    "executed_at",
    "execution_log",
    "job_unit",
    "parameters",
    "payload",
];

const FALLBACK_TARGET_SCOPE: &str =
    "Scope is defined by the complete action payload below; inspect it before approval.";

fn text(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn risk(value: &Value) -> &'static str {
    let action = super::contracts::decode::<super::contracts::ActionApprovalRequest>(value);
    let level = if action.risk_level.is_empty() {
        action.classification
    } else {
        action.risk_level
    };
    match level.to_ascii_lowercase().as_str() {
        "low" | "safe" => "LOW",
        "high" => "HIGH",
        "critical" => "CRITICAL",
        _ => "MEDIUM",
    }
}

/// Risk is a fact about a request, not a state, so it is a plain tag. The two
/// classes that call for extra care are set in stronger type, never a colour.
fn risk_tag_class(classification: &str) -> &'static str {
    match classification {
        "HIGH" | "CRITICAL" => "af-tag af-inbox-risk-elevated",
        _ => "af-tag",
    }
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

fn matches_inbox_filter(filter: &str, status: &str) -> bool {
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

fn action_job_unit(action: &Value, response: Option<&Value>) -> Option<String> {
    let from_action = action
        .get("job_unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let from_response = response
        .and_then(|resp| resp.get("job_unit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    from_action.or(from_response).map(str::to_string)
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

fn classify_approval_decision(
    verb: &str,
    action: &Value,
    response: &Value,
) -> ApprovalFeedbackKind {
    if verb == "reject" {
        return ApprovalFeedbackKind::Rejected;
    }
    let status = action
        .get("status")
        .and_then(Value::as_str)
        .or_else(|| response.get("status").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match status.as_str() {
        "failed" => ApprovalFeedbackKind::Failed(text(action, "execution_log")),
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

fn target_summary(value: &Value) -> String {
    let action = super::contracts::decode::<super::contracts::ActionApprovalRequest>(value);
    let payload = super::contracts::decode::<super::contracts::ActionScope>(&action.payload);
    let parameters = super::contracts::decode::<super::contracts::ActionScope>(&action.parameters);
    let candidates = [
        (&action.target, &payload.target, &parameters.target),
        (&action.resource, &payload.resource, &parameters.resource),
        (&action.service, &payload.service, &parameters.service),
        (&action.targets, &payload.targets, &parameters.targets),
    ];
    for (direct, payload, parameters) in candidates {
        if let Some(target) = [direct, payload, parameters]
            .into_iter()
            .flatten()
            .find(|value| !value.is_null())
        {
            return match target {
                Value::String(s) => s.clone(),
                value => value.to_string(),
            };
        }
    }
    if let Some(parsed) = parse_service_gate_command(&action.action) {
        return parsed.service;
    }
    if let Some((_, target)) = action.action.split_once(':') {
        return target.trim().into();
    }
    let parts = action.action.split_whitespace().collect::<Vec<_>>();
    if parts.len() == 2 || (parts.len() == 3 && parts[0] == "systemctl") {
        return parts.last().unwrap_or(&"").to_string();
    }
    FALLBACK_TARGET_SCOPE.into()
}

fn server_action_summary(locale: &str, action: &Value) -> String {
    let raw_action = text(action, "action");
    let title = decision_title(locale, &raw_action);
    let breakdown = analyze_action(action);
    let risk_label = af_web_core::i18n::translate(locale, breakdown.risk_level);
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

fn extract_action_parameters(value: &Value) -> Vec<(String, String)> {
    let mut entries = BTreeMap::<String, String>::new();
    if let Some(params) = value.get("parameters") {
        match params {
            Value::Object(map) => {
                for (k, v) in map {
                    if let Some(formatted) = format_parameter_value(v) {
                        entries.insert(k.clone(), formatted);
                    }
                }
            }
            other => {
                if let Some(formatted) = format_parameter_value(other) {
                    entries.insert("parameters".into(), formatted);
                }
            }
        }
    }
    if let Some(payload) = value.get("payload") {
        match payload {
            Value::Object(map) => {
                for (k, v) in map {
                    if let Some(formatted) = format_parameter_value(v) {
                        if entries.get(k) == Some(&formatted) {
                            continue;
                        }
                        let key = if entries.contains_key(k) {
                            format!("payload.{k}")
                        } else {
                            k.clone()
                        };
                        entries.insert(key, formatted);
                    }
                }
            }
            other => {
                if let Some(formatted) = format_parameter_value(other) {
                    entries.insert("payload".into(), formatted);
                }
            }
        }
    }
    if let Some(root) = value.as_object() {
        for (k, v) in root {
            if ENVELOPE_KEYS.contains(&k.as_str()) {
                continue;
            }
            if !entries.contains_key(k) {
                if let Some(formatted) = format_parameter_value(v) {
                    entries.insert(k.clone(), formatted);
                }
            }
        }
    }
    entries.into_iter().collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActionBreakdown {
    risk_level: &'static str,
    raw_classification: String,
    operation: String,
    target: String,
    manager: Option<String>,
    executable_gate: bool,
    core_impact: bool,
    parameters: Vec<(String, String)>,
}

fn analyze_action(value: &Value) -> ActionBreakdown {
    let risk_level = risk(value);
    let raw_classification = text(value, "classification");
    let raw_action = text(value, "action");
    let gate = parse_service_gate_command(&raw_action);
    let target = target_summary(value);
    let (operation, manager, executable_gate) = match gate {
        Some(parsed) => {
            let mgr = parsed.manager.or_else(|| {
                let explicit = text(value, "managed_by");
                (!explicit.trim().is_empty()).then_some(explicit)
            });
            (parsed.operation, mgr, true)
        }
        None => {
            let explicit_op = value
                .pointer("/parameters/operation")
                .or_else(|| value.pointer("/parameters/action"))
                .or_else(|| value.pointer("/payload/operation"))
                .or_else(|| value.pointer("/payload/action"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    raw_action
                        .split_once(':')
                        .map(|(verb, _)| verb.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| raw_action.clone());
            let explicit_mgr = text(value, "managed_by");
            (
                explicit_op,
                (!explicit_mgr.trim().is_empty()).then_some(explicit_mgr),
                false,
            )
        }
    };
    let core_impact = executable_gate && is_core_deferred_restart(&operation, &target);
    let mut parameters = extract_action_parameters(value);
    parameters.retain(|(key, val)| match key.as_str() {
        "operation" | "action" => val != &operation,
        "manager" | "managed_by" => manager.as_ref() != Some(val),
        "service" | "resource" | "target" => {
            val.trim_end_matches(".service") != target.trim_end_matches(".service")
        }
        _ => true,
    });
    ActionBreakdown {
        risk_level,
        raw_classification,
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
    let resource = use_api_when(can_read_services, path);
    // The request path whose response `resource.data` holds. A poll of the same view keeps
    // its loaded empty state on screen; a filter or page switch waits for its own data.
    let loaded_path = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        if !resource.loading.get() {
            loaded_path.set(Some(path.get_untracked()));
        }
    });
    let pending = use_api_typed_when::<PendingCount>(
        can_read_services,
        Signal::derive(|| "/api/v1/admin/actions/pending?status=pending&limit=1".to_string()),
    );
    let total = Memo::new(move |_| {
        resource.data.with(|data| {
            data["total"].as_u64().unwrap_or_else(|| {
                super::contracts::grid_rows::<super::contracts::ActionApprovalRequest>(data).len()
                    as u64
            }) as usize
        })
    });
    let selected = RwSignal::new(Value::Null);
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
        selected.set(Value::Null);
        detail_loading.set(false);
        detail_error.set(None);
        page.set(0);
    });
    Effect::new(move |_| {
        if !can_read_services.get() {
            return;
        }
        if let Some(total) = pending.data.get().reported_total() {
            context.pending.set(total as usize);
        }
    });
    let rows = Memo::new(move |_| {
        let filter = filter.get();
        super::contracts::grid_rows::<super::contracts::ActionApprovalRequest>(&resource.data.get())
            .into_iter()
            .filter(|a| matches_inbox_filter(&filter, a["status"].as_str().unwrap_or("")))
            .collect::<Vec<_>>()
    });
    let refresh_selected = Callback::new(move |id: i64| {
        if !open.get_untracked()
            || !context.can_read_area_untracked(PeerArea::Services)
            || selected.with_untracked(|a| a["id"].as_i64() != Some(id))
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
            let Some(result) =
                run_resource_read(job, ApiClient.get(&format!("/api/v1/admin/actions/{id}"))).await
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
            if let Ok(value) = result {
                let updated = if value["action"].is_object() {
                    value["action"].clone()
                } else {
                    value
                };
                if updated["id"].as_i64() == Some(id) {
                    selected.set(updated);
                }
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
                    if matches!(action["status"].as_str(), Some("queued" | "unavailable"))
                        && action_job_unit(action, None).is_some()
                    {
                        action["id"].as_i64()
                    } else {
                        None
                    }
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
        for row in rows.get() {
            match risk(&row) {
                "CRITICAL" | "HIGH" => critical_high += 1,
                "LOW" => low += 1,
                _ => medium += 1,
            }
        }
        (critical_high, medium, low)
    });
    let inspect = Callback::new(move |action: Value| {
        if !context.can_read_area_untracked(PeerArea::Services) {
            return;
        }
        let Some(id) = action["id"].as_i64() else {
            return;
        };
        let epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let services_grant = context.area_revocation_epoch_untracked(PeerArea::Services);
        selected.set(action);
        open.set(true);
        detail_loading.set(true);
        detail_error.set(None);
        generation.update(|g| *g += 1);
        let ticket = generation.get_untracked();
        let Some(job) = detail_reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let Some(result) =
                run_resource_read(job, ApiClient.get(&format!("/api/v1/admin/actions/{id}"))).await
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
                Ok(value) => {
                    let action = if value["action"].is_object() {
                        value["action"].clone()
                    } else {
                        value
                    };
                    if action["id"].as_i64() == Some(id) {
                        selected.set(action);
                    } else {
                        detail_error.set(Some(
                            "Action detail response did not match the requested action.".into(),
                        ));
                    }
                }
                Err(error)
                    if matches!(
                        error.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) =>
                {
                    return;
                }
                Err(error) => detail_error.set(Some(error.message)),
            }
            detail_loading.set(false);
        });
    });
    let resolved = Callback::new(move |action: Value| {
        if action["status"] == "queued" {
            filter.set("approved".to_string());
        }
        resource.data.update(|data| {
            if let Some(rows) = data["actions"].as_array_mut() {
                if let Some(row) = rows.iter_mut().find(|r| r["id"] == action["id"]) {
                    *row = action;
                }
            }
        });
        context.pending.update(|n| *n = n.saturating_sub(1));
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
                can_read_services.get() && resource.loading.get() && resource.data.with(Value::is_null)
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
                    (resource.loading.get() && resource.data.with(Value::is_null))
                        || resource.error.with(Option::is_none)
                        || !rows.with(Vec::is_empty)
                }>
                    <div class="af-v2-panel af-inbox-panel">
                        <Show when=move || resource.loading.get() && resource.data.with(Value::is_null)>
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
                                        .map(|action| {
                                            let classification = risk(&action);
                                            let status_str = text(&action, "status");
                                            let source_str = text(&action, "source");
                                            let is_ai_source = is_ai_proposal_source(&source_str);
                                            let action_id = text(&action, "id");
                                            let exec_log = text(&action, "execution_log");
                                            let job_unit = text(&action, "job_unit");
                                            let reason_str = text(&action, "reason");
                                            let created_at = text(&action, "created_at");
                                            let locale_str = crate::tabs::l10n::locale(context);
                                            let title = decision_title(&locale_str, &text(&action, "action"));
                                            let target = target_summary(&action);
                                            let review_aria = action.clone();
                                            let review = action;
                                            view! {
                                                <section class="af-row af-inbox-row">
                                                    <div class="af-inbox-row-main">
                                                        <div class="af-inbox-row-body">
                                                            <div class="af-inbox-row-head">
                                                                <h3 class="af-inbox-row-title">
                                                                    {title}
                                                                </h3>
                                                                <Badge
                                                                    label=crate::tabs::l10n::fmt_label(&status_str)
                                                                    tone=status_tone(&status_str)
                                                                />
                                                                <span class=risk_tag_class(classification)>
                                                                    {move || tt(context, classification)}
                                                                </span>
                                                            </div>
                                                            <div class="af-inbox-row-meta">
                                                                <span class="af-inbox-target">{tt(context, &target)}</span>
                                                                <span class="af-inbox-meta-item">
                                                                    {format!(
                                                                        "{} · #{}",
                                                                        tt(context, &source_str),
                                                                        action_id,
                                                                    )}
                                                                </span>
                                                                {(!created_at.trim().is_empty()).then(|| view! {
                                                                    <span class="af-inbox-meta-item">
                                                                        <Icon name=IconName::Clock />
                                                                        <span>{move || crate::tabs::l10n::fmt_time(context, &created_at)}</span>
                                                                    </span>
                                                                })}
                                                            </div>
                                                            {(!reason_str.trim().is_empty()).then(|| {
                                                                if is_ai_source {
                                                                    view! {
                                                                        <div class="af-inbox-untrusted-rationale">
                                                                            <span class="af-inbox-untrusted-label">
                                                                                {move || tt(context, "Inbox.aiRationaleUntrusted")}
                                                                            </span>
                                                                            <p class="af-inbox-row-reason af-inbox-untrusted-text">
                                                                                {reason_str}
                                                                            </p>
                                                                        </div>
                                                                    }
                                                                    .into_any()
                                                                } else {
                                                                    view! {
                                                                        <p class="af-inbox-row-reason">
                                                                            {reason_str}
                                                                        </p>
                                                                    }
                                                                    .into_any()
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
                                                                    let current_locale = crate::tabs::l10n::locale(context);
                                                                    format!(
                                                                        "{}: {}",
                                                                        tt(context, "Inspect action"),
                                                                        server_action_summary(&current_locale, &review_aria),
                                                                    )
                                                                }
                                                                on:click=move |_| inspect.run(review.clone())
                                                            >
                                                                <span>{move || tt(context, "Inspect action")}</span>
                                                                <Icon name=IconName::ChevronRight />
                                                            </button>
                                                        </div>
                                                    </div>
                                                </section>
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
                            tt_with(context, "{count} records loaded. Execution results and resolver identity come from the audit record.", &[("count", &super::contracts::grid_rows::<super::contracts::ActionApprovalRequest>(&resource.data.get()).len().to_string())])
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

#[component]
fn ActionDetailModal(
    open: RwSignal<bool>,
    action: RwSignal<Value>,
    loading: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    on_resolved: Callback<Value>,
    on_refresh_action: Callback<i64>,
) -> impl IntoView {
    let context = app();
    let draft = RwSignal::new(FormDraft::new(json!({"reason":""})));
    let draft_id = RwSignal::new(Value::Null);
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
        draft_id.set(Value::Null);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Services) {
            exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm.set(false);
        }
    });
    Effect::new(move |_| {
        let id = action.get()["id"].clone();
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
    let execute = Callback::new(move |(): ()| {
        if busy.get_untracked()
            || loading.get_untracked()
            || error.with_untracked(Option::is_some)
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
        {
            return;
        }
        let record = action.get_untracked();
        if record["status"] != "pending" {
            return;
        }
        let Some(id) = record["id"].as_i64() else {
            return;
        };
        let verb = decision.get_untracked();
        if !matches!(verb.as_str(), "approve" | "reject") {
            return;
        }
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
                .post(&format!("/api/v1/admin/actions/{id}/{verb}"), None)
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(data) => {
                    let updated = data["action"].clone();
                    if updated["id"].as_i64() != Some(id) {
                        outcome.set(Some(
                            "Unexpected action response. Refresh the inbox to confirm the result."
                                .into(),
                        ));
                    } else {
                        on_resolved.run(updated.clone());
                        if action.with_untracked(|a| a["id"].as_i64() == Some(id)) {
                            action.set(updated.clone());
                        }
                        let feedback = classify_approval_decision(&verb, &updated, &data);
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
                        if updated["status"] != "queued"
                            && action.with_untracked(|a| a["id"].as_i64() == Some(id))
                        {
                            outcome.set(Some(message.clone()));
                        }
                        context.toast(message, is_error);
                    }
                }
                Err(error) => {
                    if action.with_untracked(|a| a["id"].as_i64() == Some(id)) {
                        outcome.set(Some(error.message.clone()));
                    }
                    context.toast(tt(context, &error.message), true);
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
        decision.set(verb);
        if matches!(risk(&action.get_untracked()), "HIGH" | "CRITICAL") {
            confirm.set(true);
        } else {
            execute.run(());
        }
    });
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
                        {move || decision_title(&crate::tabs::l10n::locale(context), &text(&action.get(), "action"))}
                    </h3>
                    {move || {
                        let current = action.get();
                        let breakdown = analyze_action(&current);
                        let status_str = text(&current, "status");
                        let action_id = text(&current, "id");
                        let raw_class = breakdown.raw_classification.clone();
                        let show_raw_class = !raw_class.trim().is_empty()
                            && !raw_class.eq_ignore_ascii_case(breakdown.risk_level);
                        view! {
                            <div class="af-inbox-detail-chips">
                                <span class=risk_tag_class(breakdown.risk_level)>
                                    {tt(context, breakdown.risk_level)}
                                </span>
                                {show_raw_class.then(|| view! {
                                    <Badge label=raw_class tone="muted" />
                                })}
                                {(!status_str.is_empty()).then(|| view! {
                                    <Badge
                                        label=crate::tabs::l10n::fmt_label(&status_str)
                                        tone=status_tone(&status_str)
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
                                {(!action_id.is_empty()).then(|| view! {
                                    <span class="af-inbox-id-mono">{format!("#{action_id}")}</span>
                                })}
                            </div>
                        }
                    }}
                </div>
                {move || {
                    let current = action.get();
                    let breakdown = analyze_action(&current);
                    let status_str = text(&current, "status");
                    let source_str = text(&current, "source");
                    let is_ai_source = is_ai_proposal_source(&source_str);
                    let reason_str = text(&current, "reason");
                    let exec_log = text(&current, "execution_log");
                    let job_unit = text(&current, "job_unit");
                    let resolved_by = text(&current, "resolved_by");
                    let resolved_at = text(&current, "resolved_at");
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
                                        <dd>{tt(context, breakdown.risk_level)}</dd>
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
                                        <dd>{crate::tabs::l10n::fmt_time(context, &text(&current, "created_at"))}</dd>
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
                }}
                <details class="af-inbox-disclosure">
                    <summary class="af-disclosure af-inbox-disclosure-summary">
                        <Icon name=IconName::ChevronRight class="af-inbox-disclosure-chev" />
                        <span>{move || tt(context, "Full payload and command parameters")}</span>
                    </summary>
                    <pre class="af-code af-inbox-code af-inbox-code--payload af-v2-scroll" tabindex="0">
                        {move || serde_json::to_string_pretty(&action.get()).unwrap_or_default()}
                    </pre>
                </details>
                <Show when=move || action.with(|a| a["status"] == "pending")>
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
                                            d.value().map(|v| text(&v, "reason")).unwrap_or_default()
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
                                        if action.with(|a| analyze_action(a).core_impact) {
                                            tt(context, "Inbox.approveQueueRestart")
                                        } else {
                                            tt(context, "Approve & Execute")
                                        }
                                    }}
                                </span>
                            </button>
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
                    message=Signal::derive(move || tt_with(context, "{verb} action #{id}: {action}. Target / blast radius: {target}. Confirm after reviewing the full command and parameters.", &[("verb", &(tt(context, &(decision.get()).to_string())).to_string()), ("id", &(text(&action.get(), "id")).to_string()), ("action", &(tt(context, &(text(&action.get(), "action")).to_string())).to_string()), ("target", &tt(context, &target_summary(&action.get())))]))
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
    fn deferred_restart_decisions_report_the_server_state() {
        let valid_unit = "aetherflow-self-update-restart-aetherflow-api-0123456789abcdef.service";

        // Queued deferred core restart with valid receipt never claims executed.
        let queued_action = json!({
            "id": 41,
            "action": "restart_service:aetherflow-api:systemd",
            "status": "queued",
            "job_unit": valid_unit
        });
        assert_eq!(
            classify_approval_decision(
                "approve",
                &queued_action,
                &json!({"status": "queued", "job_unit": valid_unit, "action": queued_action})
            ),
            ApprovalFeedbackKind::Queued {
                job_unit: valid_unit.into(),
            }
        );

        // Queued response missing or invalid receipt identity flags missing receipt.
        let missing_receipt = json!({
            "id": 41,
            "action": "restart_service:aetherflow-api:systemd",
            "status": "queued"
        });
        assert_eq!(
            classify_approval_decision("approve", &missing_receipt, &json!({"status": "queued"})),
            ApprovalFeedbackKind::QueuedMissingReceipt
        );

        // Unavailable outcome never claims executed.
        let unavail = json!({
            "id": 41,
            "action": "restart_service:aetherflow-api:systemd",
            "status": "unavailable",
            "job_unit": valid_unit
        });
        assert_eq!(
            classify_approval_decision("approve", &unavail, &json!({})),
            ApprovalFeedbackKind::Unavailable
        );

        // Executable gate stuck in `approved` without receipt warns unconfirmed.
        let interrupted = json!({
            "id": 41,
            "action": "restart_service:aetherflow-api:systemd",
            "status": "approved"
        });
        assert_eq!(
            classify_approval_decision("approve", &interrupted, &json!({})),
            ApprovalFeedbackKind::ApprovedUnconfirmed
        );

        // Non-executable subsystem proposal keeps subsystem ownership message.
        let subsystem = json!({
            "id": 42,
            "action": "Apply egress bandwidth throttle",
            "status": "approved"
        });
        assert_eq!(
            classify_approval_decision("approve", &subsystem, &json!({})),
            ApprovalFeedbackKind::ApprovedSubsystem
        );

        // Synchronous action confirmed executed stays executed.
        let sync_done = json!({
            "id": 43,
            "action": "restart_service:sonarr:systemd",
            "status": "executed"
        });
        assert_eq!(
            classify_approval_decision("approve", &sync_done, &json!({"status": "executed"})),
            ApprovalFeedbackKind::Executed
        );

        // Failed and rejected actions classify accurately.
        assert_eq!(
            classify_approval_decision(
                "approve",
                &json!({"id": 44, "status": "failed", "execution_log": "unit failed"}),
                &json!({})
            ),
            ApprovalFeedbackKind::Failed("unit failed".into())
        );
        assert_eq!(
            classify_approval_decision(
                "reject",
                &json!({"id": 45, "status": "rejected"}),
                &json!({})
            ),
            ApprovalFeedbackKind::Rejected
        );

        // Envelope key `job_unit` is excluded from generic extracted parameters.
        let extracted = extract_action_parameters(&queued_action);
        assert!(!extracted.iter().any(|(k, _)| k == "job_unit"));
    }

    #[test]
    fn analyze_action_extracts_structured_parameters_gate_manager_and_core_impact() {
        let core = analyze_action(&json!({
            "id": 9,
            "action": "restart_service:aetherflow-api:systemd",
            "classification": "critical",
            "source": "FlowAI",
            "status": "pending",
            "reason": "Recycle API worker"
        }));
        assert_eq!(core.risk_level, "CRITICAL");
        assert_eq!(core.operation, "restart");
        assert_eq!(core.target, "aetherflow-api");
        assert_eq!(core.manager.as_deref(), Some("systemd"));
        assert!(core.executable_gate);
        assert!(core.core_impact);
        assert!(core.parameters.is_empty());
        let fixture = json!({
            "action": "restart_service:jellyfin:systemd", "target": "jellyfin.service",
            "parameters": {"service":"jellyfin","manager":"systemd","grace_seconds":30},
            "payload": {"service":"jellyfin","manager":"systemd","grace_seconds":30}
        });
        assert_eq!(
            decision_title("fr", &text(&fixture, "action")),
            "Redémarrer Jellyfin"
        );
        assert_eq!(
            analyze_action(&fixture).parameters,
            vec![("grace_seconds".into(), "30".into())]
        );

        let rich = analyze_action(&json!({
            "id": 12,
            "action": "Apply bandwidth throttle",
            "classification": "warn",
            "source": "SecurityGateway",
            "status": "pending",
            "parameters": {
                "interface": "eth0",
                "rate_mbps": 250,
                "targets": ["198.51.100.82", "198.51.100.99"]
            },
            "payload": {
                "burst_kb": 64
            },
            "timeout_secs": 30
        }));
        assert_eq!(rich.risk_level, "MEDIUM");
        assert!(!rich.executable_gate);
        assert!(!rich.core_impact);
        assert_eq!(
            rich.parameters,
            vec![
                ("burst_kb".into(), "64".into()),
                ("interface".into(), "eth0".into()),
                ("rate_mbps".into(), "250".into()),
                ("targets".into(), "198.51.100.82, 198.51.100.99".into()),
                ("timeout_secs".into(), "30".into()),
            ]
        );
    }

    #[test]
    fn ai_proposal_source_detection_is_case_insensitive_trimmed_and_strict() {
        for source in [
            "FlowAI",
            "flowai",
            "  FLOWAI \n",
            "webmcp",
            "WebMCP",
            "  webmcp ",
        ] {
            assert!(
                is_ai_proposal_source(source),
                "expected AI source for {source:?}"
            );
        }
        for source in [
            "",
            "   ",
            "af-heal",
            "operator",
            "SecurityGateway",
            "watchdog",
            "flowai-admin",
            "not-flowai",
        ] {
            assert!(
                !is_ai_proposal_source(source),
                "did not expect AI source for {source:?}"
            );
        }
    }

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
        let core_restart = json!({
            "id": 91,
            "action": "restart_service:aetherflow-api:systemd",
            "classification": "critical",
            "source": "FlowAI",
            "status": "pending",
            "reason": untrusted_note,
        });
        assert_eq!(risk(&core_restart), "CRITICAL");
        assert_eq!(
            risk_tag_class(risk(&core_restart)),
            "af-tag af-inbox-risk-elevated"
        );
        let core_breakdown = analyze_action(&core_restart);
        assert_eq!(core_breakdown.risk_level, "CRITICAL");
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

        let stop_service = json!({
            "id": 92,
            "action": "stop_service:jellyfin:systemd",
            "classification": "warn",
            "source": "FlowAI",
            "status": "pending",
            "reason": untrusted_note,
        });
        assert_eq!(risk(&stop_service), "MEDIUM");
        assert_eq!(risk_tag_class(risk(&stop_service)), "af-tag");
        let stop_breakdown = analyze_action(&stop_service);
        assert_eq!(stop_breakdown.operation, "stop");
        assert_eq!(stop_breakdown.target, "jellyfin");
        assert_eq!(stop_breakdown.manager.as_deref(), Some("systemd"));
        assert!(stop_breakdown.executable_gate);
        assert!(!stop_breakdown.core_impact);
        let stop_summary = server_action_summary("en", &stop_service);
        assert_eq!(stop_summary, "Stop Jellyfin · jellyfin · systemd · MEDIUM");
        assert!(!stop_summary.contains("Completely safe"));

        let subsystem_without_target = json!({
            "id": 93,
            "action": "Rotate ephemeral tokens",
            "classification": "high",
            "source": "operator",
            "status": "pending",
        });
        assert_eq!(
            server_action_summary("en", &subsystem_without_target),
            "Rotate ephemeral tokens · HIGH"
        );
    }
}
