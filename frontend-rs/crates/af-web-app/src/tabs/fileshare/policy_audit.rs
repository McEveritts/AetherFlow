//! Read-only access policy and the backend's recorded McBrowser operations.
use super::types::{AuditPage, SharePathRule, SharePolicy};
use crate::state::{app, use_api_when, AppContext, PeerArea};
use crate::tabs::contracts::decode;
use crate::tabs::l10n::{fmt_label, fmt_time, tt, EmptyState};
use crate::tabs::mcbrowser::events::audit_trigger_key;
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use crate::tabs::settings::ResourceFeedback;
use af_web_core::format::EMPTY_VALUE;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;

fn permission_state(value: Option<bool>) -> (Option<&'static str>, &'static str) {
    match value {
        Some(true) => (None, "Allowed"),
        Some(false) => (Some("warn"), "Denied"),
        None => (Some("muted"), "Unrecorded"),
    }
}

/// Known triggers use the McBrowser audit wording (one shared list,
/// `mcbrowser::events::AUDIT_TRIGGER_IDS`); an id the catalogs do not know shows raw.
fn audit_action_label(context: AppContext, trigger: &str) -> String {
    audit_trigger_key(trigger)
        .map(|key| tt(context, &key))
        .unwrap_or_else(|| trigger.to_owned())
}

/// An empty audit cell shows one em dash, like the McBrowser audit tables.
fn or_empty_value(value: String) -> String {
    if value.trim().is_empty() {
        EMPTY_VALUE.to_owned()
    } else {
        value
    }
}

fn rule_display_pattern(rule: &SharePathRule) -> &str {
    if rule.regex {
        if let Some(raw) = rule
            .extra
            .get("regexp")
            .and_then(|value| value.get("raw"))
            .and_then(Value::as_str)
            .filter(|raw| !raw.trim().is_empty())
        {
            return raw;
        }
    }
    rule.path.as_str()
}

fn audit_status_tone(status: &str) -> Option<&'static str> {
    match status.trim().to_ascii_lowercase().as_str() {
        "completed" | "success" | "ok" | "delivered" => None,
        "pending" | "queued" | "warning" | "in_progress" => Some("warn"),
        "failed" | "error" | "denied" | "rejected" => Some("bad"),
        _ => Some("muted"),
    }
}

fn audit_status_label(context: AppContext, status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "completed" => tt(context, "Completed"),
        "failed" => tt(context, "Failed"),
        "pending" => tt(context, "Pending"),
        _ => {
            let translated = tt(context, status);
            if translated == status {
                fmt_label(status)
            } else {
                translated
            }
        }
    }
}

#[component]
pub(super) fn SharePolicyView() -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let resource = use_api_when(can_read_files, "/api/v1/auth/mcbrowser/policy".to_owned());
    let policy = Signal::derive(move || decode::<SharePolicy>(&resource.data.get()));
    view! {
        <section class="af-v2-panel af-fx-panel af-fx-sp-panel">
            <div class="af-fx-head">
                <h2>{move || tt(context, "Share policy")}</h2>
                <span class="af-fx-meta">
                    {move || tt(
                        context,
                        "Your McBrowser storage policy decides what you can share.",
                    )}
                </span>
            </div>
            <Show when=move || !can_read_files.get()>
                <div class="af-fx-panel-alert">
                    <div role="status" class="af-fx-callout" data-tone="warn">
                        <Icon name=IconName::CircleAlert />
                        <span class="af-fx-callout-body">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Files, false)
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
                </div>
            </Show>
            <div class="af-fx-panel-feedback">
                <ResourceFeedback resource />
            </div>
            <Show when=move || {
                can_read_files.get()
                    && !resource.loading.get()
                    && resource.error.with(Option::is_none)
            }>
                <dl class="af-fx-facts af-fx-sp-facts">
                    <div>
                        <dt>{move || tt(context, "Scope")}</dt>
                        <dd class="af-fx-mono af-fx-sp-scope">
                            {move || {
                                let scope = policy.get().scope;
                                if scope.trim().is_empty() {
                                    "—".to_owned()
                                } else {
                                    scope
                                }
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt class="af-fx-cap">{move || tt(context, "share")}</dt>
                        <dd class="af-fx-sp-stat">
                            {move || {
                                let (tone, key) = permission_state(policy.get().permissions.share);
                                view! {
                                    <span class="af-fx-status">
                                        <span
                                            class="af-v2-dot"
                                            data-tone=tone
                                            aria-hidden="true"
                                        ></span>
                                        <span>{move || tt(context, key)}</span>
                                    </span>
                                }
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "Common.download")}</dt>
                        <dd class="af-fx-sp-stat">
                            {move || {
                                let (tone, key) =
                                    permission_state(policy.get().permissions.download);
                                view! {
                                    <span class="af-fx-status">
                                        <span
                                            class="af-v2-dot"
                                            data-tone=tone
                                            aria-hidden="true"
                                        ></span>
                                        <span>{move || tt(context, key)}</span>
                                    </span>
                                }
                            }}
                        </dd>
                    </div>
                </dl>
                <div class="af-fx-sp-grid">
                    <div class="af-fx-sp-col">
                        <h3>{move || tt(context, "Permissions")}</h3>
                        <div class="af-fx-perm-list">
                            {move || {
                                let p = policy.get().permissions;
                                [
                                    ("read", p.read),
                                    ("create", p.create),
                                    ("rename", p.rename),
                                    ("modify", p.modify),
                                    ("delete", p.delete),
                                    ("share", p.share),
                                    ("download", p.download),
                                    ("execute", p.execute),
                                ]
                                    .into_iter()
                                    .map(|(key, value)| {
                                        let allowed = value == Some(true);
                                        let (tone, state_key) = permission_state(value);
                                        let icon = match value {
                                            Some(true) => view! { <Icon name=IconName::Check /> }.into_any(),
                                            Some(false) => view! { <Icon name=IconName::X /> }.into_any(),
                                            None => view! { <FxIcon name=FxIconName::Minus /> }.into_any(),
                                        };
                                        // The state is text: visually hidden for Allowed and
                                        // Denied (the icon shows it), visible for Unrecorded.
                                        let state_class = if value.is_some() {
                                            "af-fx-sr"
                                        } else {
                                            "af-fx-perm-state"
                                        };
                                        view! {
                                            <span
                                                class="af-fx-perm-item"
                                                class:af-fx-perm-no=!allowed
                                                data-tone=tone
                                                title=move || tt(context, state_key)
                                            >
                                                {icon}
                                                <span class="af-fx-cap">
                                                    {move || tt(context, key)}
                                                </span>
                                                <span class=state_class>
                                                    {move || tt(context, state_key)}
                                                </span>
                                            </span>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </div>
                    </div>
                    <div class="af-fx-sp-col">
                        <h3>{move || tt(context, "Path rules")}</h3>
                        {move || {
                            let rules = policy.get().rules;
                            if rules.is_empty() {
                                view! {
                                    <p class="af-fx-sp-empty">
                                        {move || tt(context, "No path rules")}
                                    </p>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <div class="af-fx-tbl-wrap af-fx-sp-tbl-wrap">
                                        <table class="af-fx-tbl af-fx-sp-tbl">
                                            <caption class="af-fx-sr">
                                                {move || tt(context, "Path rules")}
                                            </caption>
                                            <thead>
                                                <tr>
                                                    <th scope="col">"#"</th>
                                                    <th scope="col">
                                                        {move || tt(context, "Path prefix")}
                                                    </th>
                                                    <th scope="col">
                                                        {move || tt(context, "Effect")}
                                                    </th>
                                                    <th scope="col">
                                                        {move || tt(context, "Match")}
                                                    </th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                {rules
                                                    .into_iter()
                                                    .enumerate()
                                                    .map(|(index, rule)| {
                                                        let pattern =
                                                            rule_display_pattern(&rule).to_owned();
                                                        let effect_key = if rule.allow {
                                                            "Allow"
                                                        } else {
                                                            "Deny"
                                                        };
                                                        let match_key = if rule.regex {
                                                            "Regex"
                                                        } else {
                                                            "Prefix"
                                                        };
                                                        view! {
                                                            <tr>
                                                                <td class="af-fx-faint af-fx-num">
                                                                    {index + 1}
                                                                </td>
                                                                <td class="af-fx-mono">{pattern}</td>
                                                                <td>
                                                                    {move || tt(context, effect_key)}
                                                                </td>
                                                                <td class="af-fx-faint">
                                                                    {move || tt(context, match_key)}
                                                                </td>
                                                            </tr>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </tbody>
                                        </table>
                                    </div>
                                }
                                .into_any()
                            }
                        }}
                    </div>
                </div>
                <details class="af-fx-raw">
                    <summary>{move || tt(context, "Full policy (JSON)")}</summary>
                    <pre class="af-code af-fx-raw-pre">
                        {move || serde_json::to_string_pretty(&policy.get()).unwrap_or_default()}
                    </pre>
                </details>
            </Show>
        </section>
    }
}

#[component]
pub(super) fn ShareAuditView() -> impl IntoView {
    let context = app();
    let can_read_files =
        Signal::derive(move || context.is_admin() && context.can_read_area(PeerArea::Files));
    let resource = use_api_when(
        can_read_files,
        "/api/v1/auth/mcbrowser/audit-events?limit=100".to_owned(),
    );
    let audit = Signal::derive(move || decode::<AuditPage>(&resource.data.get()));
    view! {
        <section class="af-v2-panel af-fx-panel af-fx-audit-panel">
            <div class="af-fx-head">
                <h2>{move || tt(context, "Audit log")}</h2>
                <span class="af-fx-head-tools">
                    <Show when=move || can_read_files.get() && audit.get().truncated>
                        <span class="af-fx-meta">
                            {move || tt(context, "Showing the latest 100 events")}
                        </span>
                    </Show>
                    <button
                        type="button"
                        class="af-v2-icon-btn"
                        disabled=move || !can_read_files.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_else(|| tt(context, "Common.refresh"))
                        }
                        aria-label=move || tt(context, "Common.refresh")
                        on:click=move |_| {
                            if can_read_files.get_untracked() {
                                resource.refresh();
                            }
                        }
                    >
                        <Icon name=IconName::RefreshCw />
                    </button>
                </span>
            </div>
            <Show when=move || !can_read_files.get()>
                <div class="af-fx-panel-alert">
                    <div role="status" class="af-fx-callout" data-tone="warn">
                        <Icon name=IconName::CircleAlert />
                        <span class="af-fx-callout-body">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Files, false)
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
                </div>
            </Show>
            <div class="af-fx-panel-feedback">
                <ResourceFeedback resource />
            </div>
            <Show when=move || can_read_files.get() && !audit.get().events.is_empty()>
                <div class="af-fx-tbl-wrap af-fx-audit-tbl-wrap">
                    <table class="af-fx-tbl">
                        <caption class="af-fx-sr">
                            {move || tt(context, "Share audit events")}
                        </caption>
                        <thead>
                            <tr>
                                {["Time", "User", "Action", "Path", "Status"]
                                    .into_iter()
                                    .map(|label| {
                                        view! {
                                            <th scope="col">{move || tt(context, label)}</th>
                                        }
                                    })
                                    .collect_view()}
                            </tr>
                        </thead>
                        <tbody>
                            {move || {
                                if !can_read_files.get() {
                                    Vec::new()
                                } else {
                                    audit.get().events
                                }
                                .into_iter()
                                .map(|row| {
                                    let raw_timestamp = row.timestamp.clone();
                                    let display_timestamp = row.timestamp;
                                    let raw_trigger = row.trigger;
                                    let status_tone = audit_status_tone(&row.status);
                                    let raw_status = row.status;
                                    let has_user = !row.username.trim().is_empty();
                                    let has_path = !row.relative_path.trim().is_empty();
                                    view! {
                                        <tr>
                                            <td class="af-fx-num" title=raw_timestamp>
                                                {move || fmt_time(context, &display_timestamp)}
                                            </td>
                                            <td class:af-fx-faint=!has_user>
                                                {or_empty_value(row.username)}
                                            </td>
                                            <td>
                                                {move || audit_action_label(context, &raw_trigger)}
                                            </td>
                                            <td class:af-fx-mono=has_path class:af-fx-faint=!has_path>
                                                {or_empty_value(row.relative_path)}
                                            </td>
                                            <td>
                                                <span class="af-fx-status">
                                                    <span
                                                        class="af-v2-dot"
                                                        data-tone=status_tone
                                                        aria-hidden="true"
                                                    ></span>
                                                    <span>
                                                        {move || {
                                                            audit_status_label(context, &raw_status)
                                                        }}
                                                    </span>
                                                </span>
                                            </td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                            }}
                        </tbody>
                    </table>
                </div>
            </Show>
            <Show when=move || {
                can_read_files.get()
                    && !resource.loading.get()
                    && resource.error.with(Option::is_none)
                    && audit.get().events.is_empty()
            }>
                <div class="af-fx-audit-empty">
                    <EmptyState title="No matching events" />
                </div>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn permission_state_maps_allowed_denied_and_unrecorded() {
        assert_eq!(permission_state(Some(true)), (None, "Allowed"));
        assert_eq!(permission_state(Some(false)), (Some("warn"), "Denied"));
        assert_eq!(permission_state(None), (Some("muted"), "Unrecorded"));
    }

    #[test]
    fn empty_audit_cells_show_one_em_dash() {
        assert_eq!(or_empty_value(String::new()), "—");
        assert_eq!(or_empty_value("  ".to_owned()), "—");
        assert_eq!(or_empty_value("alex".to_owned()), "alex");
    }

    #[test]
    fn rule_display_pattern_prefers_raw_regexp_when_regex_enabled() {
        let prefix: SharePathRule =
            serde_json::from_value(json!({"path": "Backups", "allow": true, "regex": false}))
                .unwrap();
        assert_eq!(rule_display_pattern(&prefix), "Backups");

        let regex_rule: SharePathRule = serde_json::from_value(json!({
            "path": "Media",
            "allow": true,
            "regex": true,
            "regexp": {"raw": "^Media/.*\\.mkv$"}
        }))
        .unwrap();
        assert_eq!(rule_display_pattern(&regex_rule), "^Media/.*\\.mkv$");

        let regex_fallback: SharePathRule = serde_json::from_value(json!({
            "path": "Media",
            "allow": true,
            "regex": true
        }))
        .unwrap();
        assert_eq!(rule_display_pattern(&regex_fallback), "Media");
    }

    #[test]
    fn audit_status_tone_matches_semantic_colours() {
        assert_eq!(audit_status_tone("completed"), None);
        assert_eq!(audit_status_tone("Completed"), None);
        assert_eq!(audit_status_tone("pending"), Some("warn"));
        assert_eq!(audit_status_tone("queued"), Some("warn"));
        assert_eq!(audit_status_tone("failed"), Some("bad"));
        assert_eq!(audit_status_tone("unknown"), Some("muted"));
    }
}
