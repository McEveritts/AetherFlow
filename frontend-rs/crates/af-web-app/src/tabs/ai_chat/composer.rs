//! Writing to FlowAI: the floating v2 composer, admin live-telemetry switch,
//! context selector, and docked disclaimer.
use super::state::ChatState;
use super::valid_model;
use crate::state::{AppContext, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsCast;

/// `(label, prompt)` pairs offered as one-click diagnostic questions.
pub(crate) const DIAGNOSTIC_PROMPTS: [(&str, &str); 4] = [
    (
        "Analyze CPU & Memory Pressure",
        "Analyze CPU, memory and disk use and identify resource bottlenecks.",
    ),
    (
        "Inspect Failing Systemd Units",
        "Review running services and identify failed or degraded units that need attention.",
    ),
    (
        "Summarize Storage & Quotas",
        "Review storage capacity, quota use and media pipeline bottlenecks.",
    ),
    (
        "Audit Recent Security Events",
        "Summarize recent security events and identify any that need investigation.",
    ),
];

/// One docked-composer disclaimer line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Disclaimer {
    AdminFull,
    AdminShort,
    Member,
}

impl Disclaimer {
    fn label(self, context: AppContext) -> String {
        match self {
            Self::AdminFull => tt(context, "AiChat.disclaimer"),
            Self::AdminShort => tt(context, "AiChat.disclaimerShort"),
            Self::Member => tt(context, "AiChat.disclaimerMember"),
        }
    }
}

/// Selects the `(full, short)` composer disclaimers for the active user's
/// role. Non-admins have no approval inbox, so both the full and the compact
/// line use the member disclaimer.
pub(crate) fn composer_disclaimers(is_admin: bool) -> (Disclaimer, Disclaimer) {
    if is_admin {
        (Disclaimer::AdminFull, Disclaimer::AdminShort)
    } else {
        (Disclaimer::Member, Disclaimer::Member)
    }
}

/// Welcome-composer placeholder copy by role. Members do not receive live
/// host telemetry, so their prompt stays general rather than server-scoped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerPlaceholder {
    Admin,
    Member,
}

impl ComposerPlaceholder {
    pub(crate) fn for_role(is_admin: bool) -> Self {
        if is_admin {
            Self::Admin
        } else {
            Self::Member
        }
    }

    fn label(self, context: AppContext) -> String {
        match self {
            Self::Admin => tt(context, "AiChat.composerPlaceholder"),
            Self::Member => tt(context, "AiChat.composerPlaceholderMember"),
        }
    }
}

/// Explanation shown in the centered welcome composer toolbar when sending is
/// blocked: read-only Settings grant gets the dedicated read-only copy, while
/// unreachable, revoked, incompatible, no-grant, or non-admin remote states
/// surface the real `area_block_reason` text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ComposerBlockHint {
    ReadOnly,
    Reason(String),
}

pub(crate) fn composer_block_hint(
    centered: bool,
    can_read_settings: bool,
    can_write_settings: bool,
    block_reason: Option<String>,
) -> Option<ComposerBlockHint> {
    if !centered || can_write_settings {
        return None;
    }
    if can_read_settings {
        Some(ComposerBlockHint::ReadOnly)
    } else {
        block_reason
            .filter(|reason| !reason.trim().is_empty())
            .map(ComposerBlockHint::Reason)
    }
}

/// Pure row-count fallback for browsers without `field-sizing: content`
/// (Firefox, Safari): clamps the line count to `1..=8` when docked and `2..=8`
/// when centered on the welcome screen.
pub(crate) fn fallback_textarea_rows(text: &str, centered: bool) -> u32 {
    let min_rows = if centered { 2 } else { 1 };
    let lines = text.split('\n').count() as u32;
    lines.clamp(min_rows, 8)
}

/// Pure row-count helper combining explicit newlines with measured wrapped
/// overflow (`scrollHeight` vs `clientHeight` and `lineHeight`), capped at 8.
#[cfg_attr(not(any(target_arch = "wasm32", test)), allow(dead_code))]
pub(crate) fn fallback_textarea_rows_from_metrics(
    text: &str,
    centered: bool,
    scroll_height: f64,
    client_height: f64,
    padding_y: f64,
    line_height: f64,
) -> u32 {
    let base = fallback_textarea_rows(text, centered);
    if text.is_empty()
        || !line_height.is_finite()
        || line_height <= 0.0
        || !scroll_height.is_finite()
        || !client_height.is_finite()
        || scroll_height <= client_height + 1.0
    {
        return base;
    }
    let content_h = (scroll_height - padding_y.max(0.0)).max(0.0);
    // Subtract a 1px subpixel cushion so exact multiples of line-height do not
    // round up to an extra blank row.
    let measured = ((content_h - 1.0).max(0.0) / line_height).ceil() as u32;
    let min_rows = if centered { 2 } else { 1 };
    base.max(measured).clamp(min_rows, 8)
}

#[cfg(target_arch = "wasm32")]
fn parse_css_px(raw: &str) -> Option<f64> {
    let px = raw.trim().strip_suffix("px")?;
    let val = px.parse::<f64>().ok()?;
    val.is_finite().then_some(val)
}

#[cfg(target_arch = "wasm32")]
fn measure_textarea_rows(el: &web_sys::HtmlTextAreaElement, text: &str, centered: bool) -> u32 {
    let base = fallback_textarea_rows(text, centered);
    if text.is_empty() || !el.is_connected() {
        return base;
    }
    // Temporarily size to the newline baseline so shrinking drafts measure
    // their actual wrapped height rather than the previous larger box.
    el.set_rows(base);
    let scroll_h = el.scroll_height() as f64;
    let client_h = el.client_height() as f64;
    let (padding_y, line_height) = web_sys::window()
        .and_then(|window| window.get_computed_style(el).ok().flatten())
        .map(|style| {
            let pt = style
                .get_property_value("padding-top")
                .ok()
                .and_then(|v| parse_css_px(&v))
                .unwrap_or(15.0);
            let pb = style
                .get_property_value("padding-bottom")
                .ok()
                .and_then(|v| parse_css_px(&v))
                .unwrap_or(6.0);
            let lh = style
                .get_property_value("line-height")
                .ok()
                .and_then(|v| parse_css_px(&v))
                .unwrap_or_else(|| {
                    style
                        .get_property_value("font-size")
                        .ok()
                        .and_then(|v| parse_css_px(&v))
                        .map_or(23.25, |fs| fs * 1.55)
                });
            (pt + pb, lh)
        })
        .unwrap_or((21.0, 23.25));
    let rows = fallback_textarea_rows_from_metrics(
        text,
        centered,
        scroll_h,
        client_h,
        padding_y,
        line_height,
    );
    el.set_rows(rows);
    rows
}

#[cfg(not(target_arch = "wasm32"))]
fn measure_textarea_rows(_el: &web_sys::HtmlTextAreaElement, text: &str, centered: bool) -> u32 {
    fallback_textarea_rows(text, centered)
}

fn supports_field_sizing_content() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(window) = web_sys::window() else {
            return false;
        };
        let Ok(css) = js_sys::Reflect::get(&window, &"CSS".into()) else {
            return false;
        };
        let Ok(supports) = js_sys::Reflect::get(&css, &"supports".into()) else {
            return false;
        };
        let Ok(func) = supports.dyn_into::<js_sys::Function>() else {
            return false;
        };
        func.call2(&css, &"field-sizing".into(), &"content".into())
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Pure helper for the non-`field-sizing` fallback path: consumes the last
/// value measured synchronously in `on:input` and returns `true` when the
/// reactive effect is seeing that exact same draft (so each keystroke measures
/// once instead of twice).
pub(crate) fn should_skip_effect_measure(
    last_measured: &mut Option<String>,
    current: &str,
) -> bool {
    last_measured.take().as_deref() == Some(current)
}

/// Returns `false` on coarse pointers (phones/touch mode) so swapping between
/// the welcome composer and the docked composer never raises the on-screen
/// keyboard after tapping a suggestion card.
pub(crate) fn should_focus_swap_for_pointer(coarse_pointer: bool) -> bool {
    !coarse_pointer
}

/// Returns true when focus should move into `target` after swapping between
/// the welcome composer and the docked composer: only on non-coarse pointers,
/// when focus was lost to `<body>`/`<html>` (because the previous control
/// unmounted) or still sits in the outgoing composer/suggestions region.
pub(crate) fn should_focus_after_composer_swap(
    target: &web_sys::HtmlTextAreaElement,
    to_docked: bool,
) -> bool {
    if !should_focus_swap_for_pointer(super::transcript::matches_coarse_pointer()) {
        return false;
    }
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let Some(active) = doc.active_element() else {
        return true;
    };
    if active.is_same_node(Some(target.as_ref())) {
        return false;
    }
    let tag = active.tag_name();
    if tag.eq_ignore_ascii_case("BODY") || tag.eq_ignore_ascii_case("HTML") {
        return true;
    }
    let outgoing = if to_docked {
        ".af-v2-welcome-composer, .af-v2-sugg"
    } else {
        ".af-v2-chat-dock, .af-v2-composer, .af-v2-transcript"
    };
    active.closest(outgoing).ok().flatten().is_some()
}

/// Shared floating composer surface, used both docked beneath the transcript
/// and centered inside the empty-conversation welcome screen.
#[component]
pub(crate) fn ComposerBox(
    state: ChatState,
    #[prop(optional)] centered: bool,
    #[prop(optional)] textarea_ref: NodeRef<leptos::html::Textarea>,
) -> impl IntoView {
    let context = state.context;
    let ChatState {
        input,
        busy,
        model,
        attach,
        context_mode,
        provider_ready,
        send,
        ..
    } = state;

    let native_field_sizing = supports_field_sizing_content();
    let fallback_rows = RwSignal::new(fallback_textarea_rows(&input.get_untracked(), centered));
    let last_measured_by_input = StoredValue::new(None::<String>);

    if !native_field_sizing {
        Effect::new(move |_| {
            let val = input.get();
            let mut skip = false;
            last_measured_by_input.update_value(|slot| {
                skip = should_skip_effect_measure(slot, &val);
            });
            if skip {
                return;
            }
            if val.is_empty() {
                let min_rows = fallback_textarea_rows("", centered);
                fallback_rows.set(min_rows);
                if let Some(el) = textarea_ref.get().filter(|el| el.is_connected()) {
                    el.set_rows(min_rows);
                }
                return;
            }
            if let Some(el) = textarea_ref.get().filter(|el| el.is_connected()) {
                if el.value() == val {
                    let rows = measure_textarea_rows(&el, &val, centered);
                    fallback_rows.set(rows);
                    return;
                }
            }
            fallback_rows.set(fallback_textarea_rows(&val, centered));
        });
    }

    let block_hint = move || {
        composer_block_hint(
            centered,
            context.can_read_area(PeerArea::Settings),
            context.can_write_area(PeerArea::Settings),
            context.area_block_reason(PeerArea::Settings, true),
        )
    };

    let rows_attr = move || {
        if native_field_sizing {
            if centered { "2" } else { "1" }.to_string()
        } else {
            fallback_rows.get().to_string()
        }
    };

    view! {
        <form
            class="af-v2-composer"
            data-centered=centered.then_some("true")
            on:submit=move |e| {
                e.prevent_default();
                send.run(());
            }
        >
            <textarea
                node_ref=textarea_ref
                class="af-v2-composer-input af-v2-scroll"
                rows=rows_attr
                aria-label=move || tt(context, "Message FlowAI")
                placeholder=move || ComposerPlaceholder::for_role(context.is_admin()).label(context)
                prop:value=move || input.get()
                on:input=move |e| {
                    let val = event_target_value(&e);
                    if !native_field_sizing {
                        let rows = if let Some(el) =
                            textarea_ref.get_untracked().filter(|el| el.is_connected())
                        {
                            measure_textarea_rows(&el, &val, centered)
                        } else {
                            fallback_textarea_rows(&val, centered)
                        };
                        fallback_rows.set(rows);
                        last_measured_by_input.set_value(Some(val.clone()));
                    }
                    input.set(val);
                }
                on:keydown=move |e: web_sys::KeyboardEvent| {
                    if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
                        e.prevent_default();
                        send.run(());
                    }
                }
            ></textarea>
            <div class="af-v2-composer-tools">
                {move || {
                    block_hint().map(|hint| match hint {
                        ComposerBlockHint::ReadOnly => view! {
                            <span class="af-v2-composer-readonly">
                                <Icon name=IconName::Lock />
                                <span>
                                    {move || {
                                        let server = context
                                            .active_server_name()
                                            .filter(|name| !name.trim().is_empty())
                                            .unwrap_or_else(|| tt(context, "PeerSwitch.thisServer"));
                                        tt_with(
                                            context,
                                            "AiChat.readOnlyComposerHint",
                                            &[("server", &server)],
                                        )
                                    }}
                                </span>
                            </span>
                        }
                        .into_any(),
                        ComposerBlockHint::Reason(reason) => view! {
                            <span class="af-v2-composer-readonly">
                                <Icon name=IconName::CircleAlert />
                                <span>{reason}</span>
                            </span>
                        }
                        .into_any(),
                    })
                }}
                <Show when=move || context.is_admin() && provider_ready.get()>
                    <button
                        type="button"
                        role="switch"
                        aria-checked=move || if attach.get() { "true" } else { "false" }
                        aria-label=move || tt(context, "Attach live telemetry and service health")
                        class="af-v2-chip af-v2-chip--sm af-v2-telemetry-switch"
                        data-tone=move || attach.get().then_some("ok")
                        on:click=move |_| attach.update(|on| *on = context.is_admin() && !*on)
                    >
                        <span
                            class="af-v2-dot"
                            data-tone=move || (!attach.get()).then_some("muted")
                            aria-hidden="true"
                        ></span>
                        <span>{move || tt(context, "Live Telemetry")}</span>
                    </button>
                    <span
                        class="af-v2-select-wrap"
                        data-disabled=move || (!attach.get()).then_some("true")
                    >
                        <select
                            class="af-v2-chip af-v2-chip--sm af-v2-context-select"
                            aria-label=move || tt(context, "AiChat.telemetryContext")
                            disabled=move || !attach.get()
                            prop:value=move || context_mode.get()
                            on:change=move |e| context_mode.set(event_target_value(&e))
                        >
                            <option value="full">
                                {move || tt(context, "Metrics + recent events")}
                            </option>
                            <option value="metrics">
                                {move || tt(context, "Metrics only")}
                            </option>
                            <option value="logs">
                                {move || tt(context, "Recent events only")}
                            </option>
                        </select>
                        <Icon name=IconName::ChevronDown class="af-v2-select-chev" />
                    </span>
                </Show>
                <span class="af-v2-composer-spacer" aria-hidden="true"></span>
                <Show when=move || provider_ready.get()>
                    <span class="af-v2-composer-hint">
                        {move || tt(context, "Enter to send · Shift+Enter for a new line")}
                    </span>
                </Show>
                <button
                    type="submit"
                    class="af-v2-icon-btn af-v2-send"
                    aria-label=move || tt(context, "Send")
                    disabled=move || {
                        busy.get()
                            || input.get().trim().is_empty()
                            || !provider_ready.get()
                            || !valid_model(&model.get())
                    }
                    title=move || {
                        if let Some(reason) = context.area_block_reason(PeerArea::Settings, true) {
                            reason
                        } else if provider_ready.get() && !valid_model(&model.get()) {
                            tt(context, "AiChat.sendNeedsModel")
                        } else {
                            String::new()
                        }
                    }
                >
                    <Icon name=IconName::ArrowUp />
                </button>
            </div>
        </form>
    }
}

/// Docked composer beneath a populated conversation. When the conversation is
/// empty, [`super::welcome::Welcome`] hosts [`ComposerBox`] centered instead so
/// only one message input exists in the DOM at a time.
#[component]
pub(crate) fn Composer(state: ChatState) -> impl IntoView {
    let context = state.context;
    let ChatState {
        settings,
        active,
        has_messages,
        busy,
        provider,
        ..
    } = state;

    let dock_textarea = NodeRef::<leptos::html::Textarea>::new();
    let prev_focus_state = StoredValue::new(None::<(String, bool)>);
    let pending_dock_focus = StoredValue::new(false);

    Effect::new(move |_| {
        let thread_id = active.get();
        let showing_welcome = !has_messages.get() && !busy.get();
        let prev = prev_focus_state.get_value();
        prev_focus_state.set_value(Some((thread_id.clone(), showing_welcome)));

        if let Some((prev_thread, was_welcome)) = prev {
            if prev_thread == thread_id && was_welcome && !showing_welcome {
                pending_dock_focus.set_value(true);
            } else if showing_welcome || prev_thread != thread_id {
                pending_dock_focus.set_value(false);
            }
        }

        if pending_dock_focus.get_value() {
            if let Some(el) = dock_textarea.get().filter(|el| el.is_connected()) {
                pending_dock_focus.set_value(false);
                if should_focus_after_composer_swap(&el, true) {
                    let _ = el.focus();
                }
            }
        }
    });

    view! {
        <Show when=move || has_messages.get() || busy.get()>
            <div class="af-v2-dock-inner">
                <Show when=move || {
                    context.can_write_area(PeerArea::Settings)
                        && has_messages.get()
                        && settings.data.with(Value::is_object)
                        && provider.with(String::is_empty)
                }>
                    <p class="af-v2-provider-hint" role="status">
                        {move || {
                            tt(
                                context,
                                if context.is_admin() {
                                    "AiChat.chooseProvider"
                                } else {
                                    "AiChat.pickProvider"
                                },
                            )
                        }}
                    </p>
                </Show>
                <ComposerBox state=state centered=false textarea_ref=dock_textarea />
                <p class="af-v2-disclaimer">
                    <span class="af-v2-disclaimer-full">
                        {move || composer_disclaimers(context.is_admin()).0.label(context)}
                    </span>
                    <span class="af-v2-disclaimer-short">
                        {move || composer_disclaimers(context.is_admin()).1.label(context)}
                    </span>
                </p>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_textarea_rows_clamps_docked_and_centered_line_counts() {
        assert_eq!(fallback_textarea_rows("", false), 1);
        assert_eq!(fallback_textarea_rows("single line", false), 1);
        assert_eq!(fallback_textarea_rows("line 1\nline 2", false), 2);
        assert_eq!(fallback_textarea_rows("a\nb\nc\nd\ne\nf", false), 6);
        assert_eq!(
            fallback_textarea_rows("1\n2\n3\n4\n5\n6\n7\n8\n9\n10", false),
            8
        );

        assert_eq!(fallback_textarea_rows("", true), 2);
        assert_eq!(fallback_textarea_rows("single line", true), 2);
        assert_eq!(fallback_textarea_rows("a\nb\nc", true), 3);
        assert_eq!(fallback_textarea_rows("1\n2\n3\n4\n5\n6\n7\n8\n9", true), 8);
    }

    #[test]
    fn fallback_textarea_rows_from_metrics_grows_on_wrapped_text_and_caps_at_eight() {
        // 1-line docked draft fitting inside min-height (54px) stays at 1 row.
        assert_eq!(
            fallback_textarea_rows_from_metrics("hello", false, 54.0, 54.0, 21.0, 23.25),
            1
        );
        // Empty draft resets to min_rows even if stale heights are passed.
        assert_eq!(
            fallback_textarea_rows_from_metrics("", false, 120.0, 54.0, 21.0, 23.25),
            1
        );
        assert_eq!(
            fallback_textarea_rows_from_metrics("", true, 120.0, 68.0, 21.0, 23.25),
            2
        );
        // Single-paragraph wrapped text (no newlines) grows from scrollHeight / lineHeight.
        assert_eq!(
            fallback_textarea_rows_from_metrics("wrapped", false, 68.0, 54.0, 21.0, 23.25),
            2
        );
        assert_eq!(
            fallback_textarea_rows_from_metrics("wrapped", false, 91.0, 54.0, 21.0, 23.25),
            3
        );
        assert_eq!(
            fallback_textarea_rows_from_metrics("wrapped", false, 114.0, 54.0, 21.0, 23.25),
            4
        );
        // Centered welcome composer starts at 2 rows (68px) and grows when wrapped to 3+.
        assert_eq!(
            fallback_textarea_rows_from_metrics("short", true, 68.0, 68.0, 21.0, 23.25),
            2
        );
        assert_eq!(
            fallback_textarea_rows_from_metrics("wrapped", true, 91.0, 68.0, 21.0, 23.25),
            3
        );
        // Very long wrapped paragraph caps at 8 rows.
        assert_eq!(
            fallback_textarea_rows_from_metrics("huge", false, 300.0, 54.0, 21.0, 23.25),
            8
        );
    }

    #[test]
    fn effect_measure_skips_once_for_same_value_measured_by_input_and_runs_for_programmatic_updates(
    ) {
        let mut last = None;
        // Programmatic initial or external update (nothing measured by on:input yet) -> measure.
        assert!(!should_skip_effect_measure(&mut last, "hello"));
        assert_eq!(last, None);

        // Keystroke measured "hello" in on:input -> effect skips once and clears the slot.
        last = Some("hello".into());
        assert!(should_skip_effect_measure(&mut last, "hello"));
        assert_eq!(last, None);

        // Subsequent programmatic update to the same value (e.g. rollback restore) -> measure.
        assert!(!should_skip_effect_measure(&mut last, "hello"));

        // Mismatched value clears stale slot and measures.
        last = Some("hello".into());
        assert!(!should_skip_effect_measure(&mut last, ""));
        assert_eq!(last, None);
    }

    #[test]
    fn composer_disclaimers_omit_approval_copy_for_members() {
        assert_eq!(
            composer_disclaimers(true),
            (Disclaimer::AdminFull, Disclaimer::AdminShort)
        );
        assert_eq!(
            composer_disclaimers(false),
            (Disclaimer::Member, Disclaimer::Member)
        );
    }

    #[test]
    fn composer_block_hint_distinguishes_read_only_from_other_blocked_states() {
        // Docked composer never renders a welcome-toolbar block hint.
        assert_eq!(composer_block_hint(false, true, false, None), None);
        assert_eq!(
            composer_block_hint(false, false, false, Some("Unreachable".into())),
            None
        );
        // Writable Settings -> no hint.
        assert_eq!(composer_block_hint(true, true, true, None), None);
        // Actual read-only Settings grant -> dedicated read-only hint.
        assert_eq!(
            composer_block_hint(true, true, false, Some("Read-only".into())),
            Some(ComposerBlockHint::ReadOnly)
        );
        // Unreachable / revoked / incompatible / no-grant / remote member -> area_block_reason.
        assert_eq!(
            composer_block_hint(true, false, false, Some("Peer unreachable".into())),
            Some(ComposerBlockHint::Reason("Peer unreachable".into()))
        );
        // Missing or blank reason omits the note instead of lying about read-only access.
        assert_eq!(composer_block_hint(true, false, false, None), None);
        assert_eq!(
            composer_block_hint(true, false, false, Some("   ".into())),
            None
        );
    }

    #[test]
    fn composer_placeholder_differs_for_members_and_admins() {
        assert_eq!(
            ComposerPlaceholder::for_role(true),
            ComposerPlaceholder::Admin
        );
        assert_eq!(
            ComposerPlaceholder::for_role(false),
            ComposerPlaceholder::Member
        );
    }

    #[test]
    fn composer_swap_skips_focus_on_coarse_pointers() {
        assert!(!should_focus_swap_for_pointer(true));
        assert!(should_focus_swap_for_pointer(false));
    }
}
