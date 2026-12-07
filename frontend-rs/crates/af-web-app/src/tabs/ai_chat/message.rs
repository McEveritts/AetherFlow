//! FlowAI v2 message bubbles, assistant Markdown responses, copy control,
//! and human-gated approval cards.
use super::catalog::{provider_label, Catalog};
use super::sidebar::{current_time_and_offset, effective_now_and_offset, render_relative_time};
use super::state::ChatState;
use super::text;
use crate::state::{AppContext, TabId};
use crate::tabs::l10n::{fmt_label, tt};
use af_models::ai_models as ai;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};

/// Shared handle to the single visually hidden `role="status"` live region
/// outside the transcript log used to announce clipboard copy results.
#[derive(Clone, Copy)]
pub(crate) struct CopyLive {
    pub text: RwSignal<String>,
    pub generation: RwSignal<u32>,
}

/// Visual feedback state for an assistant message's Copy control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyFeedback {
    Idle,
    Copied,
    Failed,
}

/// Value rendered inside an approval fact: either a literal string or a known
/// risk level localized at render time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FactValue {
    Text(String),
    Risk(RiskLevel),
}

/// A recognized proposal risk level. Exhaustive matches keep every level's
/// catalog key a literal that the static-key scan can see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RiskLevel {
    Low,
    Warning,
    Medium,
    High,
    Critical,
}

impl RiskLevel {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" | "info" | "safe" => Some(Self::Low),
            "warn" | "warning" => Some(Self::Warning),
            "medium" | "moderate" => Some(Self::Medium),
            "high" => Some(Self::High),
            "critical" | "danger" | "severe" => Some(Self::Critical),
            _ => None,
        }
    }

    fn dot_tone(self) -> &'static str {
        match self {
            Self::Low => "ok",
            Self::Warning | Self::Medium => "warn",
            Self::High | Self::Critical => "bad",
        }
    }

    fn label(self, context: AppContext) -> String {
        match self {
            Self::Low => tt(context, "AiChat.riskLow"),
            Self::Warning => tt(context, "AiChat.riskWarning"),
            Self::Medium => tt(context, "AiChat.riskMedium"),
            Self::High => tt(context, "AiChat.riskHigh"),
            Self::Critical => tt(context, "AiChat.riskCritical"),
        }
    }
}

/// A single key/value fact displayed inside the approval card's facts strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProposalFact {
    pub label_key: &'static str,
    pub value: FactValue,
    pub dot_tone: Option<&'static str>,
}

/// Whether a message carries a proposed or pending action requiring approval.
pub(crate) fn message_has_actions(proposal: &Value, pending: &Value) -> bool {
    proposal.is_object()
        || pending.as_array().is_some_and(|v| !v.is_empty())
        || pending.as_u64().is_some_and(|n| n > 0)
}

fn first_nonempty_str<'a>(values: &[Option<&'a Value>]) -> Option<&'a str> {
    values
        .iter()
        .flatten()
        .filter_map(|value| value.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
}

fn extract_pending_id(values: &[Option<&Value>]) -> Option<String> {
    for value in values.iter().flatten() {
        if let Some(id) = value.as_u64().filter(|&n| n > 0) {
            return Some(format!("#{id}"));
        }
        if let Some(id) = value.as_i64().filter(|&n| n > 0) {
            return Some(format!("#{id}"));
        }
        if let Some(raw) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if raw.starts_with('#') {
                return Some(raw.to_string());
            }
            return Some(format!("#{raw}"));
        }
    }
    None
}

fn resolve_fact_value(context: AppContext, value: &FactValue) -> String {
    match value {
        FactValue::Text(text) => text.clone(),
        FactValue::Risk(level) => level.label(context),
    }
}

/// Derives the compact facts strip (Action, Target, Risk, Pending action) from
/// a proposal payload and/or `pending_actions` array, skipping missing facts.
pub(crate) fn extract_proposal_facts(proposal: &Value, pending: &Value) -> Vec<ProposalFact> {
    let first_pending = pending.as_array().and_then(|items| items.first());
    let mut facts = Vec::new();

    if let Some(action) = first_nonempty_str(&[
        proposal.get("action"),
        proposal.get("title"),
        proposal.get("type"),
        proposal.get("action_type"),
        first_pending.and_then(|item| item.get("action")),
        first_pending.and_then(|item| item.get("title")),
        first_pending.and_then(|item| item.get("type")),
        first_pending.and_then(|item| item.get("action_type")),
    ]) {
        facts.push(ProposalFact {
            label_key: "Action",
            value: FactValue::Text(fmt_label(action)),
            dot_tone: None,
        });
    }

    if let Some(target) = first_nonempty_str(&[
        proposal.get("target"),
        proposal.get("service"),
        proposal.get("host"),
        proposal.get("path"),
        first_pending.and_then(|item| item.get("target")),
        first_pending.and_then(|item| item.get("service")),
    ]) {
        facts.push(ProposalFact {
            label_key: "Target",
            value: FactValue::Text(target.to_string()),
            dot_tone: None,
        });
    }

    if let Some(risk) = first_nonempty_str(&[
        proposal.get("risk_level"),
        proposal.get("risk"),
        proposal.get("danger_level"),
        proposal.get("classification"),
        first_pending.and_then(|item| item.get("risk_level")),
        first_pending.and_then(|item| item.get("risk")),
        first_pending.and_then(|item| item.get("danger_level")),
        first_pending.and_then(|item| item.get("classification")),
    ]) {
        let level = RiskLevel::parse(risk);
        facts.push(ProposalFact {
            label_key: "AiChat.factRisk",
            value: level.map_or_else(|| FactValue::Text(fmt_label(risk)), FactValue::Risk),
            dot_tone: level.map(RiskLevel::dot_tone),
        });
    }

    if let Some(pending_id) = extract_pending_id(&[
        first_pending.and_then(|item| item.get("id")),
        proposal.get("action_id"),
        proposal.get("id"),
    ]) {
        facts.push(ProposalFact {
            label_key: "AiChat.factPendingAction",
            value: FactValue::Text(pending_id),
            dot_tone: None,
        });
    }

    facts
}

/// Resolves a human-friendly model label from the live catalog or static
/// presets, falling back to the raw model id or provider label.
pub(crate) fn resolve_model_display(
    catalog: Option<&Catalog>,
    provider: &str,
    model: &str,
    provider_display: Option<&str>,
) -> Option<String> {
    let model = model.trim();
    let provider = provider.trim();
    if !model.is_empty() {
        if let Some(catalog) = catalog {
            if !provider.is_empty() {
                if let Some(entry) = catalog.models(provider).iter().find(|m| m.id == model) {
                    if !entry.label.trim().is_empty() {
                        return Some(entry.label.clone());
                    }
                }
            }
            for entry in &catalog.providers {
                if let Some(found) = entry.models.iter().find(|m| m.id == model) {
                    if !found.label.trim().is_empty() {
                        return Some(found.label.clone());
                    }
                }
            }
        }
        if !provider.is_empty() {
            if let Some(preset) = ai::presets_for(provider).find(|p| p.id == model) {
                return Some(preset.label.to_string());
            }
        }
        for info in ai::PROVIDERS {
            if let Some(preset) = ai::presets_for(info.id).find(|p| p.id == model) {
                return Some(preset.label.to_string());
            }
        }
        return Some(model.to_string());
    }
    provider_display
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(str::to_string)
}

/// Returns `"{model} · "` when a non-empty model label precedes a timestamp,
/// or an empty string when no model label is present.
pub(crate) fn format_meta_model_prefix(model: Option<&str>) -> String {
    match model.map(str::trim).filter(|s| !s.is_empty()) {
        Some(label) => format!("{label} · "),
        None => String::new(),
    }
}

/// Formats an ISO/UTC message timestamp into a static, localized absolute time
/// (`month: short`, `day: numeric`, `hour: numeric`, `minute: 2-digit`, plus
/// year when outside the current year) independent of the reactive 60 s clock.
pub(crate) fn format_absolute_time(raw: &str, locale: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let ts_ms = af_web_core::charts::parse_utc_timestamp_str_ms(raw)?;
    Some(af_web_core::format::format_timestamp_ms(ts_ms, locale))
}

async fn write_clipboard(content: &str) -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let Ok(raw) = js_sys::Reflect::get(&window.navigator(), &"clipboard".into()) else {
        return false;
    };
    let Ok(clipboard) = raw.dyn_into::<web_sys::Clipboard>() else {
        return false;
    };
    JsFuture::from(clipboard.write_text(content)).await.is_ok()
}

fn set_or_remove_attr(el: &web_sys::Element, name: &str, value: Option<&str>) {
    match value {
        Some(expected) => {
            if el.get_attribute(name).as_deref() != Some(expected) {
                let _ = el.set_attribute(name, expected);
            }
        }
        None => {
            if el.has_attribute(name) {
                let _ = el.remove_attribute(name);
            }
        }
    }
}

/// Pure predicate: whether a bounded scrollable region overflows in either
/// axis and therefore requires `tabindex="0"` for keyboard scrolling.
pub(crate) fn region_overflows(
    scroll_height: i32,
    client_height: i32,
    scroll_width: i32,
    client_width: i32,
) -> bool {
    scroll_height > client_height || scroll_width > client_width
}

/// Synchronizes keyboard reachability (`tabindex="0"`) on a bounded scroll
/// region (such as `.af-v2-approval-json` or `.af-v2-failure-detail`) while it
/// overflows in either axis.
pub(super) fn sync_scrollable_region(el: &web_sys::Element) {
    let overflows = region_overflows(
        el.scroll_height(),
        el.client_height(),
        el.scroll_width(),
        el.client_width(),
    );
    set_or_remove_attr(el, "tabindex", overflows.then_some("0"));
}

/// Whether `sync_scrollable_markdown` must temporarily clear `data-overflow`
/// before measuring `scrollWidth > clientWidth` so the CSS cell floor on
/// overflowing `<table>` elements cannot latch overflow after widening.
pub(crate) fn should_clear_overflow_before_measure(tag_name: &str, had_overflow: bool) -> bool {
    had_overflow && tag_name.eq_ignore_ascii_case("table")
}

/// Post-measurement attribute and scroll-position plan for a Markdown `<table>`
/// or `<pre>` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkdownOverflowSync {
    pub tabindex: Option<&'static str>,
    pub data_overflow: Option<&'static str>,
    pub restore_scroll_left: Option<i32>,
}

/// Computes `tabindex`, `data-overflow`, and optional `scrollLeft` restoration
/// from a block's natural horizontal measurement.
pub(crate) fn plan_markdown_overflow_sync(
    cleared_before_measure: bool,
    saved_scroll_left: i32,
    natural_scroll_width: i32,
    client_width: i32,
) -> MarkdownOverflowSync {
    let overflows = natural_scroll_width > client_width;
    MarkdownOverflowSync {
        tabindex: overflows.then_some("0"),
        data_overflow: overflows.then_some("true"),
        restore_scroll_left: (cleared_before_measure && overflows && saved_scroll_left != 0)
            .then_some(saved_scroll_left),
    }
}

const TABLE_SCROLL_HINT_CLASS: &str = "af-v2-table-scroll-hint";

fn sync_table_scroll_hint(table: &web_sys::Element, show: bool, scroll_hint: &str) {
    let existing = table
        .next_element_sibling()
        .filter(|sib| sib.class_list().contains(TABLE_SCROLL_HINT_CLASS));
    let hint_text = scroll_hint.trim();
    if show && !hint_text.is_empty() {
        if let Some(el) = existing {
            if el.text_content().as_deref() != Some(hint_text) {
                el.set_text_content(Some(hint_text));
            }
            return;
        }
        let Some(doc) = table.owner_document() else {
            return;
        };
        let Ok(el) = doc.create_element("p") else {
            return;
        };
        el.set_class_name(TABLE_SCROLL_HINT_CLASS);
        let _ = el.set_attribute("aria-hidden", "true");
        el.set_text_content(Some(hint_text));
        let _ = table.insert_adjacent_element("afterend", &el);
    } else if let Some(el) = existing {
        el.remove();
    }
}

/// Synchronizes keyboard reachability (`tabindex="0"`) and the flat overflow
/// continuation cue (`data-overflow="true"` plus a compact hint under
/// overflowing tables) on horizontally scrollable Markdown tables and code
/// blocks (`<pre>`) so keyboard navigation and axe
/// `scrollable-region-focusable` pass at every viewport.
///
/// For `<table>` elements that already have `data-overflow`, clears the
/// attribute synchronously before measuring so the `min-width: 14ch` cell floor
/// cannot latch overflow after the column widens.
fn sync_scrollable_markdown(root: &web_sys::Element, scroll_hint: &str) {
    if let Ok(blocks) = root.query_selector_all("table, pre") {
        for idx in 0..blocks.length() {
            let Some(el) = blocks
                .item(idx)
                .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
            else {
                continue;
            };
            let is_table = el.tag_name().eq_ignore_ascii_case("table");
            let clear_before_measure = should_clear_overflow_before_measure(
                &el.tag_name(),
                el.has_attribute("data-overflow"),
            );
            let saved_scroll_left = if clear_before_measure {
                let left = el.scroll_left();
                let _ = el.remove_attribute("data-overflow");
                left
            } else {
                0
            };
            let plan = plan_markdown_overflow_sync(
                clear_before_measure,
                saved_scroll_left,
                el.scroll_width(),
                el.client_width(),
            );
            set_or_remove_attr(&el, "tabindex", plan.tabindex);
            set_or_remove_attr(&el, "data-overflow", plan.data_overflow);
            if let Some(left) = plan.restore_scroll_left {
                el.set_scroll_left(left);
            }
            if is_table {
                sync_table_scroll_hint(&el, plan.data_overflow.is_some(), scroll_hint);
            }
        }
    }
}

type TableMutationObserver = (js_sys::Object, wasm_bindgen::closure::Closure<dyn FnMut()>);
type TableResizeObserver = (
    web_sys::ResizeObserver,
    wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
);

/// Observes a bounded scrollable `<pre>` using the same `ResizeObserver` +
/// `on_cleanup` disconnect lifecycle as [`sync_scrollable_markdown`].
pub(super) fn observe_scrollable_region(pre_ref: NodeRef<leptos::html::Pre>) {
    let resize_observer = StoredValue::new_local(None::<TableResizeObserver>);

    Effect::new(move |_| {
        let Some(pre) = pre_ref.get() else {
            return;
        };
        let el: web_sys::Element = pre.unchecked_into();
        sync_scrollable_region(&el);

        if resize_observer.with_value(Option::is_none) {
            let observed = el.clone();
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(
                move |_entries: js_sys::Array| {
                    sync_scrollable_region(&observed);
                },
            );
            if let Ok(observer) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
                observer.observe(&el);
                resize_observer.set_value(Some((observer, cb)));
            }
        }
    });

    on_cleanup(move || {
        resize_observer.update_value(|slot| {
            if let Some((observer, _)) = slot.take() {
                observer.disconnect();
            }
        });
    });
}

fn observe_child_list(
    target: &web_sys::Element,
    callback: &wasm_bindgen::closure::Closure<dyn FnMut()>,
) -> Option<js_sys::Object> {
    let window = web_sys::window()?;
    let ctor = js_sys::Reflect::get(&window, &"MutationObserver".into())
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    let args = js_sys::Array::of1(callback.as_ref().unchecked_ref());
    let observer = js_sys::Reflect::construct(&ctor, &args)
        .ok()?
        .dyn_into::<js_sys::Object>()
        .ok()?;
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"childList".into(), &true.into());
    let _ = js_sys::Reflect::set(&options, &"subtree".into(), &true.into());
    let observe = js_sys::Reflect::get(&observer, &"observe".into())
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    observe.call2(&observer, target, &options).ok()?;
    Some(observer)
}

fn disconnect_mutation_observer(observer: &js_sys::Object) {
    if let Ok(disconnect) = js_sys::Reflect::get(observer, &"disconnect".into()) {
        if let Ok(func) = disconnect.dyn_into::<js_sys::Function>() {
            let _ = func.call0(observer);
        }
    }
}

#[component]
pub(crate) fn MessageItem(
    state: ChatState,
    message: Value,
    is_last: Signal<bool>,
    copy_live: CopyLive,
) -> impl IntoView {
    let context = state.context;
    let own = message["role"] == "user";
    let body = text(&message, "text");

    if own {
        return view! {
            <article class="af-v2-msg-user">
                <span class="sr-only">{move || tt(context, "You")}</span>
                <div class="af-v2-bubble">{body}</div>
            </article>
        }
        .into_any();
    }

    let proposal = message["payload"].clone();
    let pending = message["pending_actions"].clone();
    let has_actions = message_has_actions(&proposal, &pending);
    let model_id = text(&message, "model");
    let provider_id = text(&message, "provider");
    let timestamp = text(&message, "at");
    let copy_source = body.clone();

    let copy_state = RwSignal::new(CopyFeedback::Idle);
    let copy_gen = RwSignal::new(0u32);

    let on_copy = move |_| {
        let text_to_copy = copy_source.clone();
        copy_gen.update(|g| *g = g.wrapping_add(1));
        let ticket = copy_gen.get_untracked();
        copy_live.generation.update(|g| *g = g.wrapping_add(1));
        let live_ticket = copy_live.generation.get_untracked();
        // Clear the shared status region before awaiting so consecutive
        // identical outcomes (e.g. two copies in a row) re-announce cleanly.
        copy_live.text.set(String::new());
        spawn_local(async move {
            let ok = write_clipboard(&text_to_copy).await;
            if copy_state.try_get_untracked().is_none()
                || copy_gen.try_get_untracked() != Some(ticket)
            {
                return;
            }
            if ok {
                copy_state.set(CopyFeedback::Copied);
            } else {
                copy_state.set(CopyFeedback::Failed);
            }
            let announcement = tt(
                context,
                if ok {
                    "SettingsUi.copied"
                } else {
                    "SettingsUi.copyFailed"
                },
            );
            if copy_live.generation.try_get_untracked() == Some(live_ticket) {
                copy_live.text.set(announcement);
            }
            gloo_timers::future::TimeoutFuture::new(2000).await;
            if copy_state.try_get_untracked().is_some()
                && copy_gen.try_get_untracked() == Some(ticket)
            {
                copy_state.set(CopyFeedback::Idle);
            }
            if copy_live.generation.try_get_untracked() == Some(live_ticket) {
                copy_live.text.set(String::new());
            }
        });
    };

    let md_ref = NodeRef::<leptos::html::Div>::new();
    let resize_observer = StoredValue::new_local(None::<TableResizeObserver>);
    let mutation_observer = StoredValue::new_local(None::<TableMutationObserver>);
    let scroll_hint = Signal::derive(move || tt(context, "AiChat.scrollForMore"));

    Effect::new(move |_| {
        let Some(md_div) = md_ref.get() else {
            return;
        };
        let hint = scroll_hint.get();
        let md_el: web_sys::Element = md_div.unchecked_into();
        sync_scrollable_markdown(&md_el, &hint);

        if resize_observer.with_value(Option::is_none) {
            let observed = md_el.clone();
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(
                move |_entries: js_sys::Array| {
                    let hint = scroll_hint.try_get_untracked().unwrap_or_default();
                    sync_scrollable_markdown(&observed, &hint);
                },
            );
            if let Ok(observer) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
                observer.observe(&md_el);
                resize_observer.set_value(Some((observer, cb)));
            }
        }

        if mutation_observer.with_value(Option::is_none) {
            let observed = md_el.clone();
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
                let hint = scroll_hint.try_get_untracked().unwrap_or_default();
                sync_scrollable_markdown(&observed, &hint);
            });
            if let Some(observer) = observe_child_list(&md_el, &cb) {
                mutation_observer.set_value(Some((observer, cb)));
            }
        }
    });

    on_cleanup(move || {
        resize_observer.update_value(|slot| {
            if let Some((observer, _)) = slot.take() {
                observer.disconnect();
            }
        });
        mutation_observer.update_value(|slot| {
            if let Some((observer, _)) = slot.take() {
                disconnect_mutation_observer(&observer);
            }
        });
    });

    let model_label = Memo::new(move |_| {
        let provider_name =
            (!provider_id.trim().is_empty()).then(|| provider_label(context, &provider_id));
        state.provider_catalog.with(|catalog| {
            resolve_model_display(
                catalog.as_ref(),
                &provider_id,
                &model_id,
                provider_name.as_deref(),
            )
        })
    });
    let timestamp_trimmed = timestamp.trim().to_string();
    let has_timestamp =
        af_web_core::charts::parse_utc_timestamp_str_ms(&timestamp_trimmed).is_some();

    view! {
        <article class="af-v2-msg-ai" data-last=move || is_last.get().then_some("true")>
            <div class="af-v2-mark af-v2-ai-avatar" aria-hidden="true">
                <Icon name=IconName::Sparkles />
            </div>
            <div class="af-v2-ai-meta">
                <strong>{move || tt(context, "FlowAI")}</strong>
                {if has_timestamp {
                    let datetime_visible = timestamp_trimmed.clone();
                    let datetime_sr = timestamp_trimmed.clone();
                    let timestamp_abs = timestamp_trimmed.clone();
                    let timestamp_rel = timestamp_trimmed.clone();
                    let abs_time = Memo::new(move |_| {
                        let locale = crate::tabs::l10n::locale(context);
                        format_absolute_time(&timestamp_abs, &locale).unwrap_or_default()
                    });
                    let rel_time = Memo::new(move |_| {
                        let tick_ms = state.now.get();
                        let (wall_ms, local_offset_ms) = current_time_and_offset();
                        let (now_ms, local_offset_ms) =
                            effective_now_and_offset(tick_ms, wall_ms, local_offset_ms);
                        render_relative_time(context, &timestamp_rel, now_ms, local_offset_ms)
                            .unwrap_or_default()
                    });
                    view! {
                        <span class="af-v2-ai-meta-detail" aria-hidden="true">
                            {move || format_meta_model_prefix(model_label.get().as_deref())}
                            <time datetime=datetime_visible>{move || rel_time.get()}</time>
                        </span>
                        <span class="sr-only">
                            {move || format_meta_model_prefix(model_label.get().as_deref())}
                            <time datetime=datetime_sr>{move || abs_time.get()}</time>
                        </span>
                    }
                    .into_any()
                } else {
                    view! {
                        {move || {
                            model_label
                                .get()
                                .map(|label| view! { <span class="af-v2-ai-meta-detail">{label}</span> })
                        }}
                    }
                    .into_any()
                }}
            </div>
            <div class="af-v2-md" node_ref=md_ref>
                <af_web_ui::MarkdownView source=body class="af-v2-md-body" />
            </div>
            {has_actions.then(|| {
                view! { <ApprovalCard state=state proposal=proposal pending=pending /> }
            })}
            <div class="af-v2-msg-actions">
                <button
                    type="button"
                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                    aria-label=move || tt(context, "AiChat.copyMessage")
                    title=move || tt(context, "AiChat.copyMessage")
                    on:click=on_copy
                >
                    {move || match copy_state.get() {
                        CopyFeedback::Copied => view! { <Icon name=IconName::Check /> },
                        CopyFeedback::Failed => view! { <Icon name=IconName::CircleAlert /> },
                        CopyFeedback::Idle => view! { <Icon name=IconName::Copy /> },
                    }}
                </button>
                <span
                    aria-hidden="true"
                    class="af-v2-copy-status"
                    data-visible=move || (copy_state.get() != CopyFeedback::Idle).then_some("true")
                    data-tone=move || (copy_state.get() == CopyFeedback::Failed).then_some("bad")
                >
                    {move || match copy_state.get() {
                        CopyFeedback::Copied => tt(context, "SettingsUi.copied"),
                        CopyFeedback::Failed => tt(context, "SettingsUi.copyFailed"),
                        CopyFeedback::Idle => String::new(),
                    }}
                </span>
            </div>
        </article>
    }
    .into_any()
}

#[component]
fn ApprovalCard(state: ChatState, proposal: Value, pending: Value) -> impl IntoView {
    let context = state.context;
    let facts = extract_proposal_facts(&proposal, &pending);
    let pretty_json =
        serde_json::to_string_pretty(&json!({"proposal": proposal, "pending_actions": pending}))
            .unwrap_or_default();
    let json_ref = NodeRef::<leptos::html::Pre>::new();
    observe_scrollable_region(json_ref);

    view! {
        <div class="af-v2-approval">
            <div class="af-v2-approval-head">
                <div class="af-v2-approval-ico" aria-hidden="true">
                    <Icon name=IconName::ShieldAlert />
                </div>
                <div class="af-v2-approval-copy">
                    <h3>{move || tt(context, "AiChat.approvalTitle")}</h3>
                    <p>{move || tt(context, "AiChat.approvalBody")}</p>
                </div>
            </div>
            {(!facts.is_empty()).then(|| {
                let count = facts.len().to_string();
                view! {
                    <dl class="af-v2-callout-facts" data-count=count>
                        {facts
                            .into_iter()
                            .map(|fact| {
                                let label_key = fact.label_key;
                                let value = fact.value;
                                let title_value = value.clone();
                                let dot_tone = fact.dot_tone;
                                view! {
                                    <div class="af-v2-fact">
                                        <dt>{move || tt(context, label_key)}</dt>
                                        <dd title=move || resolve_fact_value(context, &title_value)>
                                            {dot_tone.map(|tone| {
                                                view! {
                                                    <span
                                                        class="af-v2-dot"
                                                        data-tone=(tone != "ok").then_some(tone)
                                                        aria-hidden="true"
                                                    ></span>
                                                }
                                            })}
                                            <span class="af-v2-fact-val">
                                                {move || resolve_fact_value(context, &value)}
                                            </span>
                                        </dd>
                                    </div>
                                }
                            })
                            .collect_view()}
                    </dl>
                }
            })}
            <div class="af-v2-approval-actions">
                <button
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-tone="warn"
                    on:click=move |_| context.select_tab(TabId::Inbox)
                >
                    {move || tt(context, "Review in Approval Inbox")}
                    <Icon name=IconName::ArrowRight />
                </button>
                <details
                    class="af-v2-approval-details"
                    on:toggle=move |_| {
                        if let Some(pre) = json_ref.get_untracked() {
                            sync_scrollable_region(pre.as_ref());
                        }
                    }
                >
                    <summary class="af-v2-btn af-v2-btn--sm" data-variant="ghost">
                        {move || tt(context, "Inspect proposal")}
                        <Icon name=IconName::ChevronDown class="af-v2-approval-chev" />
                    </summary>
                    <pre node_ref=json_ref class="af-code af-v2-approval-json af-v2-scroll">
                        {pretty_json}
                    </pre>
                </details>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proposal_facts_extract_fixture_payload_and_pending_id() {
        let proposal = json!({
            "action": "prune_transcode_cache",
            "target": "atlas.example.com",
            "risk_level": "low",
        });
        let pending = json!([
            {"id": 412, "action": "prune_transcode_cache", "status": "pending", "risk_level": "low"}
        ]);
        let facts = extract_proposal_facts(&proposal, &pending);
        assert_eq!(
            facts,
            vec![
                ProposalFact {
                    label_key: "Action",
                    value: FactValue::Text("Prune transcode cache".into()),
                    dot_tone: None,
                },
                ProposalFact {
                    label_key: "Target",
                    value: FactValue::Text("atlas.example.com".into()),
                    dot_tone: None,
                },
                ProposalFact {
                    label_key: "AiChat.factRisk",
                    value: FactValue::Risk(RiskLevel::Low),
                    dot_tone: Some("ok"),
                },
                ProposalFact {
                    label_key: "AiChat.factPendingAction",
                    value: FactValue::Text("#412".into()),
                    dot_tone: None,
                },
            ]
        );
    }

    #[test]
    fn proposal_facts_extract_backend_proposed_action_and_skip_missing_fields() {
        let proposal = json!({
            "type": "system_action",
            "action_id": 77,
            "title": "Restart apache2",
            "danger_level": "warn",
        });
        let facts = extract_proposal_facts(&proposal, &Value::Null);
        assert_eq!(
            facts,
            vec![
                ProposalFact {
                    label_key: "Action",
                    value: FactValue::Text("Restart apache2".into()),
                    dot_tone: None,
                },
                ProposalFact {
                    label_key: "AiChat.factRisk",
                    value: FactValue::Risk(RiskLevel::Warning),
                    dot_tone: Some("warn"),
                },
                ProposalFact {
                    label_key: "AiChat.factPendingAction",
                    value: FactValue::Text("#77".into()),
                    dot_tone: None,
                },
            ]
        );
        // Serialized backend `"type"` is used when `"action"` and `"title"` are absent.
        let type_only = extract_proposal_facts(&json!({"type": "system_action"}), &Value::Null);
        assert_eq!(
            type_only,
            vec![ProposalFact {
                label_key: "Action",
                value: FactValue::Text("System action".into()),
                dot_tone: None,
            }]
        );
        // Empty proposal + empty pending produces zero facts.
        assert!(extract_proposal_facts(&json!({}), &Value::Null).is_empty());
        // Zero action_id is skipped.
        assert!(extract_proposal_facts(&json!({"action_id": 0}), &Value::Null).is_empty());
    }

    #[test]
    fn proposal_facts_preserve_verbatim_target_and_localize_risk_levels() {
        let proposal = json!({
            "action": "stop_service",
            "service": "  af-transcode-worker  ",
            "risk": "critical",
            "id": "#99",
        });
        let facts = extract_proposal_facts(&proposal, &Value::Null);
        assert_eq!(facts.len(), 4);
        assert_eq!(
            facts[1].value,
            FactValue::Text("af-transcode-worker".into())
        );
        assert_eq!(facts[2].value, FactValue::Risk(RiskLevel::Critical));
        assert_eq!(facts[2].dot_tone, Some("bad"));
        assert_eq!(facts[3].value, FactValue::Text("#99".into()));

        // Underscored service names and short tokens stay verbatim, never humanized.
        let underscored = extract_proposal_facts(
            &json!({"target": "node_exporter", "risk_level": "medium"}),
            &Value::Null,
        );
        assert_eq!(
            underscored[0].value,
            FactValue::Text("node_exporter".into())
        );
        assert_eq!(underscored[1].value, FactValue::Risk(RiskLevel::Medium));
        assert_eq!(underscored[1].dot_tone, Some("warn"));

        // High and unknown custom risk values.
        let high = extract_proposal_facts(&json!({"risk_level": "high"}), &Value::Null);
        assert_eq!(high[0].value, FactValue::Risk(RiskLevel::High));
        assert_eq!(high[0].dot_tone, Some("bad"));

        let custom = extract_proposal_facts(&json!({"risk_level": "custom_audit"}), &Value::Null);
        assert_eq!(custom[0].value, FactValue::Text("Custom audit".into()));
        assert_eq!(custom[0].dot_tone, None);
    }

    #[test]
    fn risk_level_parses_every_alias_with_its_dot_tone() {
        let cases = [
            (RiskLevel::Low, "ok", &["low", "info", "safe"][..]),
            (RiskLevel::Warning, "warn", &["warn", "warning"][..]),
            (RiskLevel::Medium, "warn", &["medium", "moderate"][..]),
            (RiskLevel::High, "bad", &["high"][..]),
            (
                RiskLevel::Critical,
                "bad",
                &["critical", "danger", "severe"][..],
            ),
        ];
        for (level, tone, aliases) in cases {
            assert_eq!(level.dot_tone(), tone, "{level:?}");
            for alias in aliases {
                let padded = format!("  {}  ", alias.to_ascii_uppercase());
                assert_eq!(RiskLevel::parse(alias), Some(level), "{alias}");
                assert_eq!(RiskLevel::parse(&padded), Some(level), "{padded}");
            }
        }
        assert_eq!(RiskLevel::parse("custom_audit"), None);
        assert_eq!(RiskLevel::parse("   "), None);
    }

    #[test]
    fn meta_model_prefix_and_absolute_time_handle_present_and_missing_fields() {
        assert_eq!(
            format_meta_model_prefix(Some("Gemini 4 Argon")),
            "Gemini 4 Argon · "
        );
        assert_eq!(
            format_meta_model_prefix(Some("  Gemini 4 Carbon  ")),
            "Gemini 4 Carbon · "
        );
        assert_eq!(format_meta_model_prefix(Some("   ")), "");
        assert_eq!(format_meta_model_prefix(None), "");

        assert_eq!(
            format_absolute_time("2026-12-03T14:05:00Z", "en").as_deref(),
            Some("2026-12-03 14:05 UTC")
        );
        assert_eq!(
            format_absolute_time("  2026-12-03T09:30:12.450Z  ", "de").as_deref(),
            Some("2026-12-03 09:30 UTC")
        );
        assert_eq!(format_absolute_time("", "en"), None);
        assert_eq!(format_absolute_time("   ", "en"), None);
        assert_eq!(format_absolute_time("not-a-timestamp", "en"), None);
    }

    #[test]
    fn model_display_resolves_catalog_presets_and_fallback() {
        let catalog = Catalog::parse(&json!({
            "defaultProvider": "gemini",
            "defaultModel": "gemini-4-argon",
            "providers": [
                {
                    "id": "gemini",
                    "kind": "cloud",
                    "configured": true,
                    "selectable": true,
                    "models": [{"id": "gemini-4-argon", "label": "Gemini 4 Argon", "default": true}]
                }
            ]
        }));
        assert_eq!(
            resolve_model_display(catalog.as_ref(), "gemini", "gemini-4-argon", None).as_deref(),
            Some("Gemini 4 Argon")
        );
        assert_eq!(
            resolve_model_display(None, "ollama", "qwen3:8b", Some("Ollama")).as_deref(),
            Some("qwen3:8b")
        );
        assert_eq!(
            resolve_model_display(None, "ollama", "", Some("Ollama")).as_deref(),
            Some("Ollama")
        );
        assert_eq!(resolve_model_display(None, "", "", None), None);
    }

    #[test]
    fn proposal_facts_fall_back_to_pending_action_risk() {
        let proposal = json!({
            "action": "restart_service",
            "target": "vega.example.com",
        });
        let pending = json!([
            {"id": 518, "risk": "high"}
        ]);
        let facts = extract_proposal_facts(&proposal, &pending);
        assert_eq!(
            facts,
            vec![
                ProposalFact {
                    label_key: "Action",
                    value: FactValue::Text("Restart service".into()),
                    dot_tone: None,
                },
                ProposalFact {
                    label_key: "Target",
                    value: FactValue::Text("vega.example.com".into()),
                    dot_tone: None,
                },
                ProposalFact {
                    label_key: "AiChat.factRisk",
                    value: FactValue::Risk(RiskLevel::High),
                    dot_tone: Some("bad"),
                },
                ProposalFact {
                    label_key: "AiChat.factPendingAction",
                    value: FactValue::Text("#518".into()),
                    dot_tone: None,
                },
            ]
        );

        // `pending_actions[0].risk_level` still takes precedence over `risk` when both exist,
        // and `proposal.risk` still takes precedence over `pending_actions[0]`.
        let prefer_risk_level = extract_proposal_facts(
            &json!({}),
            &json!([{"risk_level": "medium", "risk": "low"}]),
        );
        assert_eq!(
            prefer_risk_level[0].value,
            FactValue::Risk(RiskLevel::Medium)
        );
        let prefer_proposal =
            extract_proposal_facts(&json!({"risk": "low"}), &json!([{"risk": "critical"}]));
        assert_eq!(prefer_proposal[0].value, FactValue::Risk(RiskLevel::Low));
    }

    #[test]
    fn should_clear_overflow_before_measure_only_resets_overflowing_tables() {
        assert!(should_clear_overflow_before_measure("TABLE", true));
        assert!(should_clear_overflow_before_measure("table", true));
        assert!(!should_clear_overflow_before_measure("TABLE", false));
        assert!(!should_clear_overflow_before_measure("PRE", true));
        assert!(!should_clear_overflow_before_measure("pre", true));
        assert!(!should_clear_overflow_before_measure("PRE", false));
    }

    #[test]
    fn plan_markdown_overflow_sync_unlatches_tables_and_preserves_scroll_position() {
        // Fresh desktop table that fits naturally.
        assert_eq!(
            plan_markdown_overflow_sync(false, 0, 680, 680),
            MarkdownOverflowSync {
                tabindex: None,
                data_overflow: None,
                restore_scroll_left: None,
            }
        );

        // Narrow table that overflows on first measurement.
        assert_eq!(
            plan_markdown_overflow_sync(false, 0, 620, 358),
            MarkdownOverflowSync {
                tabindex: Some("0"),
                data_overflow: Some("true"),
                restore_scroll_left: None,
            }
        );

        // Previously overflowing table widened back to desktop: natural width fits,
        // so both attributes clear and scrollLeft is not restored.
        assert_eq!(
            plan_markdown_overflow_sync(true, 140, 680, 680),
            MarkdownOverflowSync {
                tabindex: None,
                data_overflow: None,
                restore_scroll_left: None,
            }
        );

        // Previously overflowing table still overflows after resize: keep both
        // attributes and restore the saved horizontal scroll offset.
        assert_eq!(
            plan_markdown_overflow_sync(true, 140, 620, 420),
            MarkdownOverflowSync {
                tabindex: Some("0"),
                data_overflow: Some("true"),
                restore_scroll_left: Some(140),
            }
        );

        // RTL negative scrollLeft is preserved too; zero offset needs no write.
        assert_eq!(
            plan_markdown_overflow_sync(true, -90, 620, 420),
            MarkdownOverflowSync {
                tabindex: Some("0"),
                data_overflow: Some("true"),
                restore_scroll_left: Some(-90),
            }
        );
        assert_eq!(
            plan_markdown_overflow_sync(true, 0, 620, 420),
            MarkdownOverflowSync {
                tabindex: Some("0"),
                data_overflow: Some("true"),
                restore_scroll_left: None,
            }
        );

        // `<pre>` blocks are never cleared before measurement and drop attributes
        // cleanly once widened.
        assert_eq!(
            plan_markdown_overflow_sync(false, 0, 512, 358),
            MarkdownOverflowSync {
                tabindex: Some("0"),
                data_overflow: Some("true"),
                restore_scroll_left: None,
            }
        );
        assert_eq!(
            plan_markdown_overflow_sync(false, 0, 680, 680),
            MarkdownOverflowSync {
                tabindex: None,
                data_overflow: None,
                restore_scroll_left: None,
            }
        );
    }

    #[test]
    fn region_overflows_detects_vertical_or_horizontal_overflow() {
        assert!(!region_overflows(200, 200, 320, 320));
        assert!(!region_overflows(0, 0, 0, 0));
        assert!(region_overflows(340, 280, 320, 320));
        assert!(region_overflows(120, 120, 480, 320));
        assert!(region_overflows(340, 280, 480, 320));
    }
}
