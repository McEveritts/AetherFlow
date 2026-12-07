//! The open conversation: centered v2 transcript, smart auto-scroll,
//! in-flight busy indicator, empty-conversation welcome view, and v2 failure card.
use super::catalog::provider_label;
use super::composer::should_focus_after_composer_swap;
use super::errors;
use super::message::{observe_scrollable_region, resolve_model_display, CopyLive, MessageItem};
use super::state::{ChatState, Failure};
use super::welcome::{should_show_welcome_composer, Welcome};
use crate::state::PeerArea;
use crate::tabs::l10n::{tt, tt_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsCast;

/// Threshold (CSS px from the bottom) within which new turns auto-scroll.
const AUTO_SCROLL_THRESHOLD_PX: i32 = 120;

/// Pure decision helper: whether the current scroll position is within
/// [`AUTO_SCROLL_THRESHOLD_PX`] of the bottom of the scroll container.
pub(crate) fn is_near_bottom(scroll_height: i32, scroll_top: i32, client_height: i32) -> bool {
    let gap = scroll_height.saturating_sub(scroll_top.saturating_add(client_height));
    gap <= AUTO_SCROLL_THRESHOLD_PX
}

/// Pure decision helper for the passive `scroll` listener: updates the
/// `stick_to_bottom` flag from the live scroll geometry while keeping a
/// programmatic scroll-to-end echo sticky even if content grows before the
/// scroll event fires.
pub(crate) fn next_stick_to_bottom_on_scroll(
    scroll_height: i32,
    scroll_top: i32,
    client_height: i32,
    last_programmatic_top: Option<i32>,
) -> bool {
    if last_programmatic_top == Some(scroll_top) {
        return true;
    }
    is_near_bottom(scroll_height, scroll_top, client_height)
}

/// Pure helper for updating the pending programmatic-scroll echo after
/// `set_scroll_top`. Only a pin that actually moves `scrollTop` replaces the
/// pending echo; a no-op re-pin (`landed == before`) preserves any earlier
/// pending echo whose `scroll` event has not fired yet.
pub(crate) fn next_programmatic_top_after_pin(
    pending: Option<i32>,
    before: i32,
    landed: i32,
) -> Option<i32> {
    if landed != before {
        Some(landed)
    } else {
        pending
    }
}

/// Pure decision helper: whether a transcript transition forces a snap to the
/// bottom regardless of any intermediate layout-clamping `scroll` event.
pub(crate) fn is_forced_snap_transition(
    thread_changed: bool,
    user_sent: bool,
    was_showing_welcome: bool,
) -> bool {
    thread_changed || user_sent || was_showing_welcome
}

/// Pure decision helper for the deferred rAF snap: pins and re-sticks when a
/// forced transition is pending (even if a layout clamp cleared
/// `stick_to_bottom` before the frame ran) or when a regular snap was requested
/// while `stick_to_bottom` is true.
pub(crate) fn should_pin_on_raf(
    pending_snap: bool,
    stick_to_bottom: bool,
    pending_forced_snap: bool,
) -> bool {
    pending_forced_snap || (pending_snap && stick_to_bottom)
}

/// Pure decision helper for the content `ResizeObserver`: only pin to the
/// bottom when `stick_to_bottom` is true and the welcome view is not active.
pub(crate) fn should_pin_on_resize(stick_to_bottom: bool, showing_welcome: bool) -> bool {
    stick_to_bottom && !showing_welcome
}

/// Pure decision helper for reactive transcript transitions (mount, thread
/// switch, welcome↔conversation transitions, the user's own send, and
/// message/busy/failure updates). Sending a message always reveals it, even
/// when the reader had scrolled up; nothing else pulls a scrolled-up reader down.
pub(crate) fn next_stick_on_effect(
    current_stick: bool,
    showing_welcome: bool,
    thread_changed: bool,
    was_showing_welcome: bool,
    user_sent: bool,
    prev_scroll_height: i32,
) -> bool {
    if showing_welcome
        || thread_changed
        || was_showing_welcome
        || user_sent
        || prev_scroll_height <= 0
    {
        true
    } else {
        current_stick
    }
}

/// Reason a pending focus request on the welcome composer textarea is armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WelcomeFocusMode {
    /// No pending focus request.
    None,
    /// Focus continuity after a rolled-back first send (dock -> welcome swap
    /// on the same thread). Applies regardless of pointer type.
    Rollback,
    /// Auto-focus when initially opening FlowAI on an empty conversation
    /// (fine pointers only, once a provider is ready).
    InitialEntry,
    /// Auto-focus when starting a new conversation or switching to an empty
    /// conversation (fine pointers only, when a provider is ready).
    ThreadEntry,
    /// The user picked an empty conversation from history, so focus must land
    /// in the welcome view (any pointer, with or without a ready provider):
    /// see [`selection_focuses_title`] for which element takes it.
    Selection,
}

/// Marker `select_conversation` leaves on the transcript log when the chosen
/// thread is empty; the welcome-focus guard consumes it.
pub(crate) const SELECT_WELCOME_FOCUS_ATTR: &str = "data-select-focus";

/// Whether the conversation `id` exists and holds no messages.
pub(crate) fn is_empty_thread(threads: &[Value], id: &str) -> bool {
    threads
        .iter()
        .find(|thread| thread["id"] == id)
        .is_some_and(|thread| thread["messages"].as_array().is_none_or(Vec::is_empty))
}

/// Where a history selection of an empty thread puts focus: the welcome
/// title when no composer is shown or the pointer is coarse (touch mode
/// included), so a tap on a touch device does not raise the on-screen
/// keyboard; otherwise the welcome textarea. A keyboard-only environment
/// (`pointer: none`) counts as not coarse.
pub(crate) fn selection_focuses_title(welcome_has_composer: bool, coarse_pointer: bool) -> bool {
    !welcome_has_composer || coarse_pointer
}

/// Inputs to [`next_welcome_focus_mode`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct WelcomeFocusContext<'a> {
    pub prev: Option<(&'a str, bool)>,
    pub thread_id: &'a str,
    pub showing_welcome: bool,
    pub welcome_has_composer: bool,
    pub provider_ready: bool,
    pub catalog_loaded: bool,
    pub fine_pointer: bool,
    /// The user just picked this (empty) conversation from history.
    pub selected_empty: bool,
}

/// Pure decision helper for the welcome-composer focus guard: arms rollback
/// focus continuity on dock->welcome swaps for the same thread, and on fine
/// pointers arms initial/thread entry focus so an empty conversation with a
/// ready provider opens ready to type. Clears stale entry requests once the
/// catalog loads without a ready provider or when the composer is hidden. A
/// history selection of an empty thread arms [`WelcomeFocusMode::Selection`],
/// which survives all of those because the welcome title can take the focus.
pub(crate) fn next_welcome_focus_mode(
    current: WelcomeFocusMode,
    ctx: WelcomeFocusContext<'_>,
) -> WelcomeFocusMode {
    if !ctx.showing_welcome {
        return WelcomeFocusMode::None;
    }
    let selection_pending = current == WelcomeFocusMode::Selection
        && ctx.prev.is_some_and(|(id, _)| id == ctx.thread_id);
    if ctx.selected_empty || selection_pending {
        return WelcomeFocusMode::Selection;
    }
    if !ctx.welcome_has_composer {
        return WelcomeFocusMode::None;
    }
    let candidate = match ctx.prev {
        None => {
            if ctx.fine_pointer {
                WelcomeFocusMode::InitialEntry
            } else {
                WelcomeFocusMode::None
            }
        }
        Some((prev_thread, was_welcome)) if prev_thread == ctx.thread_id && !was_welcome => {
            WelcomeFocusMode::Rollback
        }
        Some((prev_thread, _)) if prev_thread != ctx.thread_id => {
            if ctx.fine_pointer {
                WelcomeFocusMode::ThreadEntry
            } else {
                WelcomeFocusMode::None
            }
        }
        _ => current,
    };
    match candidate {
        WelcomeFocusMode::InitialEntry | WelcomeFocusMode::ThreadEntry
            if !ctx.fine_pointer || (ctx.catalog_loaded && !ctx.provider_ready) =>
        {
            WelcomeFocusMode::None
        }
        other => other,
    }
}

#[cfg(target_arch = "wasm32")]
fn touch_mode_on(window: &web_sys::Window) -> bool {
    window
        .document()
        .and_then(|doc| doc.document_element())
        .and_then(|root| root.get_attribute("data-touch-mode"))
        .is_some_and(|mode| mode == "true")
}

#[cfg(target_arch = "wasm32")]
fn media_query_matches(window: &web_sys::Window, query: &str) -> bool {
    let Ok(match_media) = js_sys::Reflect::get(window, &"matchMedia".into()) else {
        return false;
    };
    let Ok(func) = match_media.dyn_into::<js_sys::Function>() else {
        return false;
    };
    let Ok(list) = func.call1(window, &query.into()) else {
        return false;
    };
    js_sys::Reflect::get(&list, &"matches".into())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn matches_fine_pointer() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(window) = web_sys::window() else {
            return false;
        };
        !touch_mode_on(&window) && media_query_matches(&window, "(pointer: fine)")
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Touch mode, or a coarse primary pointer: where focusing a text field raises
/// the on-screen keyboard.
pub(super) fn matches_coarse_pointer() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(window) = web_sys::window() else {
            return false;
        };
        touch_mode_on(&window) || media_query_matches(&window, "(pointer: coarse)")
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Returns true when entering an empty conversation may move focus into the
/// welcome textarea: no modal dialog or open popover is active, and focus is
/// either unset / on `<body>`/`<html>` or sits on a control that triggered
/// opening or switching to the empty conversation. Never steals focus from an
/// active user control such as sidebar search or the model picker.
fn should_focus_welcome_on_entry(target: &web_sys::Element, allow_thread_triggers: bool) -> bool {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    if doc
        .query_selector("dialog[open], [popover]:popover-open")
        .ok()
        .flatten()
        .is_some()
    {
        return false;
    }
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
    let allowed = if allow_thread_triggers {
        ".af-nav-ai, .af-v2-convos-new, .af-v2-flowai-new-narrow, .af-v2-convo-btn, .af-v2-transcript, .af-v2-flowai-drawer-toggle"
    } else {
        ".af-nav-ai"
    };
    active.closest(allowed).ok().flatten().is_some()
}

/// Index of the most recent assistant message so its Copy row stays visible
/// while a follow-up user turn is analyzing.
pub(crate) fn last_assistant_index(messages: &[Value]) -> Option<usize> {
    messages
        .iter()
        .rposition(|message| message["role"] != "user")
}

type ContentResizeObserver = (
    web_sys::ResizeObserver,
    wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
);
type PendingRaf = (i32, wasm_bindgen::closure::Closure<dyn FnMut()>);

fn pin_scroller_to_bottom(
    scroller: &web_sys::Element,
    stick_to_bottom: StoredValue<bool>,
    last_programmatic_top: StoredValue<Option<i32>>,
) {
    let target = scroller.scroll_height();
    let before = scroller.scroll_top();
    scroller.set_scroll_top(target);
    let landed = scroller.scroll_top();
    let next_echo =
        next_programmatic_top_after_pin(last_programmatic_top.get_value(), before, landed);
    last_programmatic_top.set_value(next_echo);
    stick_to_bottom.set_value(true);
}

fn cancel_pending_raf(pending_raf: StoredValue<Option<PendingRaf>, LocalStorage>) {
    pending_raf.update_value(|slot| {
        if let Some((id, _)) = slot.take() {
            if let Some(window) = web_sys::window() {
                let _ = window.cancel_animation_frame(id);
            }
        }
    });
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Deterministic 64-bit content hash for a transcript message.
pub(crate) fn message_content_hash(message: &Value) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for field in ["role", "text", "at", "model", "provider"] {
        hash = fnv1a_update(hash, field.as_bytes());
        hash = fnv1a_update(hash, b"=");
        hash = fnv1a_update(hash, message[field].as_str().unwrap_or_default().as_bytes());
        hash = fnv1a_update(hash, b"\x1f");
    }
    for field in ["payload", "pending_actions"] {
        if !message[field].is_null() {
            hash = fnv1a_update(hash, field.as_bytes());
            hash = fnv1a_update(hash, b"=");
            let serialized = serde_json::to_string(&message[field]).unwrap_or_default();
            hash = fnv1a_update(hash, serialized.as_bytes());
            hash = fnv1a_update(hash, b"\x1f");
        }
    }
    hash
}

/// Stable `<For>` render key combining thread id, index, role, and a short
/// content hash so earlier turns stay mounted when new turns arrive or roll
/// back, while a different message at the same index re-renders.
pub(crate) fn message_render_key(thread_id: &str, index: usize, message: &Value) -> String {
    let role = message["role"].as_str().unwrap_or_default();
    let hash = message_content_hash(message);
    format!("{thread_id}:{index}:{role}:{hash:016x}")
}

/// Incremental per-thread cache of `(message, render_key)` pairs so unchanged
/// earlier turns skip deep-cloning and JSON hashing when turns append or roll
/// back.
#[derive(Default)]
pub(crate) struct IndexedMessageCache {
    thread_id: String,
    entries: Vec<(Value, String)>,
}

impl IndexedMessageCache {
    /// Synchronizes cached `(Value, render_key)` entries against `messages`
    /// for `thread_id`, returning `(render_key, index)` pairs and the number
    /// of entries newly hashed (`0` for unchanged prefix turns).
    pub(crate) fn sync(
        &mut self,
        thread_id: &str,
        messages: &[Value],
    ) -> (Vec<(String, usize)>, usize) {
        if self.thread_id != thread_id {
            self.thread_id.clear();
            self.thread_id.push_str(thread_id);
            self.entries.clear();
        }
        self.entries.truncate(messages.len());
        let mut out = Vec::with_capacity(messages.len());
        let mut recomputed = 0usize;
        for (idx, message) in messages.iter().enumerate() {
            if let Some((cached_msg, cached_key)) = self.entries.get(idx) {
                if cached_msg == message {
                    out.push((cached_key.clone(), idx));
                    continue;
                }
            }
            let key = message_render_key(thread_id, idx, message);
            recomputed += 1;
            if idx < self.entries.len() {
                self.entries[idx] = (message.clone(), key.clone());
            } else {
                self.entries.push((message.clone(), key.clone()));
            }
            out.push((key, idx));
        }
        (out, recomputed)
    }
}

#[component]
pub(crate) fn Transcript(state: ChatState) -> impl IntoView {
    let context = state.context;
    let ChatState {
        active,
        messages,
        has_messages,
        busy,
        failure,
        provider,
        model,
        provider_ready,
        provider_catalog,
        catalog_loaded,
        transcript,
        ..
    } = state;

    let stick_to_bottom = StoredValue::new(true);
    let last_programmatic_top = StoredValue::new(None::<i32>);
    let prev_scroll_height = StoredValue::new(0i32);
    let prev_thread_id = StoredValue::new(String::new());
    let prev_msg_count = StoredValue::new(0usize);
    let prev_busy = StoredValue::new(false);
    let prev_has_failure = StoredValue::new(false);
    let prev_showing_welcome =
        StoredValue::new(!has_messages.get_untracked() && !busy.get_untracked());
    let pending_snap = StoredValue::new(false);
    let pending_forced_snap = StoredValue::new(false);
    let pending_welcome_top = StoredValue::new(false);

    let resize_observer = StoredValue::new_local(None::<ContentResizeObserver>);
    let scroll_listener = StoredValue::new_local(None::<gloo_events::EventListener>);
    let pending_raf = StoredValue::new_local(None::<PendingRaf>);

    Effect::new(move |_| {
        let thread_id = active.get();
        let count = messages.with(Vec::len);
        let is_busy = busy.get();
        let has_failure = failure.with(Option::is_some);

        let thread_changed = prev_thread_id.with_value(|prev| prev != &thread_id);
        let grew = count > prev_msg_count.get_value();
        let busy_started = is_busy && !prev_busy.get_value();
        let failure_shown = has_failure && !prev_has_failure.get_value();
        let was_showing_welcome = prev_showing_welcome.get_value();
        let showing_welcome = count == 0 && !is_busy;
        let user_sent = grew
            && messages.with(|list| list.last().is_some_and(|message| message["role"] == "user"));

        prev_thread_id.set_value(thread_id);
        prev_msg_count.set_value(count);
        prev_busy.set_value(is_busy);
        prev_has_failure.set_value(has_failure);
        prev_showing_welcome.set_value(showing_welcome);

        let next_stick = next_stick_on_effect(
            stick_to_bottom.get_value(),
            showing_welcome,
            thread_changed,
            was_showing_welcome,
            user_sent,
            prev_scroll_height.get_value(),
        );
        stick_to_bottom.set_value(next_stick);

        let forced = is_forced_snap_transition(thread_changed, user_sent, was_showing_welcome);
        if showing_welcome {
            if thread_changed || !was_showing_welcome {
                pending_welcome_top.set_value(true);
            }
            pending_snap.set_value(false);
            pending_forced_snap.set_value(false);
        } else {
            pending_welcome_top.set_value(false);
            if forced || grew || busy_started || failure_shown {
                pending_snap.set_value(true);
            }
            if forced {
                pending_forced_snap.set_value(true);
            }
        }

        let Some(log_el) = transcript.get() else {
            return;
        };
        let log_base: web_sys::Element = log_el.unchecked_into();
        let scroller: web_sys::Element = log_base
            .closest(".af-v2-chat-scroll")
            .ok()
            .flatten()
            .unwrap_or_else(|| log_base.clone());
        let content: web_sys::Element = log_base
            .closest(".af-v2-chat-content")
            .ok()
            .flatten()
            .unwrap_or(log_base);

        // Passive scroll listener (gloo-events uses passive: true by default).
        if scroll_listener.with_value(Option::is_none) {
            let observed_scroller = scroller.clone();
            let listener = gloo_events::EventListener::new(&scroller, "scroll", move |_| {
                let current_top = observed_scroller.scroll_top();
                let expected_prog = last_programmatic_top.get_value();
                last_programmatic_top.set_value(None);
                let stick = next_stick_to_bottom_on_scroll(
                    observed_scroller.scroll_height(),
                    current_top,
                    observed_scroller.client_height(),
                    expected_prog,
                );
                stick_to_bottom.set_value(stick);
            });
            scroll_listener.set_value(Some(listener));
        }

        // Observe the content wrapper (and scroller viewport) so async
        // Markdown worker swaps, failure callouts, and viewport/composer
        // resizes re-pin the transcript when stick_to_bottom is true.
        if resize_observer.with_value(Option::is_none) {
            let observed_scroller = scroller.clone();
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(
                move |_entries: js_sys::Array| {
                    if !observed_scroller.is_connected() {
                        return;
                    }
                    let welcome = prev_showing_welcome.get_value();
                    if should_pin_on_resize(stick_to_bottom.get_value(), welcome) {
                        pin_scroller_to_bottom(
                            &observed_scroller,
                            stick_to_bottom,
                            last_programmatic_top,
                        );
                        prev_scroll_height.set_value(observed_scroller.scroll_height());
                    }
                },
            );
            if let Ok(observer) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
                observer.observe(&content);
                if !content.is_same_node(Some(&scroller)) {
                    observer.observe(&scroller);
                }
                resize_observer.set_value(Some((observer, cb)));
            }
        }

        // Defer measure-and-scroll to the next animation frame so it runs
        // after the keyed `<For>` and `<Show>` DOM commits settle.
        cancel_pending_raf(pending_raf);
        if let Some(window) = web_sys::window() {
            let raf_scroller = scroller.clone();
            let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
                if !raf_scroller.is_connected() {
                    return;
                }
                let welcome = prev_showing_welcome.get_value();
                let should_scroll_top = pending_welcome_top.get_value();
                let should_snap = pending_snap.get_value();
                let forced_snap = pending_forced_snap.get_value();
                pending_welcome_top.set_value(false);
                pending_snap.set_value(false);
                pending_forced_snap.set_value(false);

                if welcome {
                    // Open an empty thread (or a rolled-back first turn returning
                    // to the welcome view) at the top, and keep `prev_scroll_height`
                    // at 0 so the first send always snaps to the bottom on short
                    // viewports.
                    if should_scroll_top {
                        last_programmatic_top.set_value(None);
                        raf_scroller.set_scroll_top(0);
                    }
                    prev_scroll_height.set_value(0);
                } else {
                    if should_pin_on_raf(should_snap, stick_to_bottom.get_value(), forced_snap) {
                        pin_scroller_to_bottom(
                            &raf_scroller,
                            stick_to_bottom,
                            last_programmatic_top,
                        );
                    }
                    prev_scroll_height.set_value(raf_scroller.scroll_height());
                }
            });
            if let Ok(id) = window.request_animation_frame(cb.as_ref().unchecked_ref()) {
                pending_raf.set_value(Some((id, cb)));
            }
        }
    });

    on_cleanup(move || {
        resize_observer.update_value(|slot| {
            if let Some((observer, _)) = slot.take() {
                observer.disconnect();
            }
        });
        scroll_listener.set_value(None);
        cancel_pending_raf(pending_raf);
    });

    // Focus continuity on rolled-back first send (dock -> welcome swap),
    // fine-pointer auto-focus when opening or switching to an empty thread, and
    // focus placement when an empty thread is picked from history.
    let welcome_textarea = NodeRef::<leptos::html::Textarea>::new();
    let welcome_title = NodeRef::<leptos::html::H2>::new();
    let prev_focus_state = StoredValue::new(None::<(String, bool)>);
    let pending_welcome_focus = StoredValue::new(WelcomeFocusMode::None);

    Effect::new(move |_| {
        let thread_id = active.get();
        let showing_welcome = !has_messages.get() && !busy.get();
        let ready = provider_ready.get();
        let can_write_settings = context.can_write_area(PeerArea::Settings);
        let catalog_loaded = catalog_loaded.get();
        let selected_empty = transcript.get_untracked().is_some_and(|log| {
            let requested = log.has_attribute(SELECT_WELCOME_FOCUS_ATTR);
            if requested {
                let _ = log.remove_attribute(SELECT_WELCOME_FOCUS_ATTR);
            }
            requested
        });
        let welcome_has_composer =
            should_show_welcome_composer(ready, can_write_settings, catalog_loaded);
        let fine_pointer = matches_fine_pointer();
        let prev = prev_focus_state.get_value();
        prev_focus_state.set_value(Some((thread_id.clone(), showing_welcome)));

        let next_mode = next_welcome_focus_mode(
            pending_welcome_focus.get_value(),
            WelcomeFocusContext {
                prev: prev.as_ref().map(|(id, w)| (id.as_str(), *w)),
                thread_id: &thread_id,
                showing_welcome,
                welcome_has_composer,
                provider_ready: ready,
                catalog_loaded,
                fine_pointer,
                selected_empty,
            },
        );
        pending_welcome_focus.set_value(next_mode);

        let ready_to_focus = match next_mode {
            WelcomeFocusMode::None => false,
            WelcomeFocusMode::Rollback => true,
            WelcomeFocusMode::InitialEntry | WelcomeFocusMode::ThreadEntry => ready,
            // Wait for the catalog so focus does not land in a composer that
            // is about to be replaced by the provider setup panel.
            WelcomeFocusMode::Selection => catalog_loaded,
        };
        if ready_to_focus
            && next_mode == WelcomeFocusMode::Selection
            && selection_focuses_title(welcome_has_composer, matches_coarse_pointer())
        {
            if let Some(title) = welcome_title.get().filter(|el| el.is_connected()) {
                pending_welcome_focus.set_value(WelcomeFocusMode::None);
                if should_focus_welcome_on_entry(&title, true) {
                    let _ = title.focus();
                }
            }
        } else if ready_to_focus {
            if let Some(el) = welcome_textarea.get().filter(|el| el.is_connected()) {
                pending_welcome_focus.set_value(WelcomeFocusMode::None);
                let should_focus = match next_mode {
                    WelcomeFocusMode::Rollback => should_focus_after_composer_swap(&el, false),
                    WelcomeFocusMode::InitialEntry => should_focus_welcome_on_entry(&el, false),
                    WelcomeFocusMode::ThreadEntry | WelcomeFocusMode::Selection => {
                        should_focus_welcome_on_entry(&el, true)
                    }
                    WelcomeFocusMode::None => false,
                };
                if should_focus {
                    let _ = el.focus();
                    let len = el.value().encode_utf16().count() as u32;
                    let _ = el.set_selection_range(len, len);
                }
            }
        }
    });

    let active_model_label = Memo::new(move |_| {
        let provider_id = provider.get();
        let model_id = model.get();
        let provider_name =
            (!provider_id.trim().is_empty()).then(|| provider_label(context, &provider_id));
        provider_catalog.with(|catalog| {
            resolve_model_display(
                catalog.as_ref(),
                &provider_id,
                &model_id,
                provider_name.as_deref(),
            )
        })
    });

    let copy_live = CopyLive {
        text: RwSignal::new(String::new()),
        generation: RwSignal::new(0u32),
    };

    let key_cache = StoredValue::new(IndexedMessageCache::default());
    let indexed_messages = Memo::new(move |_| {
        let thread_id = active.get();
        messages.with(|list| {
            key_cache
                .try_update_value(|cache| cache.sync(&thread_id, list).0)
                .unwrap_or_default()
        })
    });
    let last_assistant_idx = Memo::new(move |_| messages.with(|list| last_assistant_index(list)));

    view! {
        <div
            node_ref=transcript
            tabindex="-1"
            aria-live="polite"
            role="log"
            aria-label=move || tt(context, "FlowAI conversation")
            class="af-v2-transcript"
            data-empty=move || (!has_messages.get() && !busy.get()).then_some("true")
        >
            <Show when=move || has_messages.get() || busy.get()>
                <div class="af-v2-col">
                    <For
                        each=move || indexed_messages.get()
                        key=|(key, _)| key.clone()
                        let:entry
                    >
                        {
                            let (_, idx) = entry;
                            let message = messages.with_untracked(|list| {
                                list.get(idx).cloned().unwrap_or(Value::Null)
                            });
                            let is_last =
                                Signal::derive(move || last_assistant_idx.get() == Some(idx));
                            view! {
                                <MessageItem
                                    state=state
                                    message=message
                                    is_last=is_last
                                    copy_live=copy_live
                                />
                            }
                        }
                    </For>
                    <Show when=move || busy.get()>
                        <div class="af-v2-msg-ai af-v2-msg-busy">
                            <div class="af-v2-mark af-v2-ai-avatar" aria-hidden="true">
                                <Icon name=IconName::Sparkles />
                            </div>
                            <div class="af-v2-ai-meta">
                                <strong>{move || tt(context, "FlowAI")}</strong>
                                {move || {
                                    active_model_label.get().map(|label| {
                                        view! { <span class="af-v2-ai-meta-detail">{label}</span> }
                                    })
                                }}
                            </div>
                            <div class="af-v2-thinking">
                                <span class="af-v2-dots" aria-hidden="true">
                                    <i></i>
                                    <i></i>
                                    <i></i>
                                </span>
                                <span>{move || tt(context, "FlowAI is analyzing…")}</span>
                            </div>
                        </div>
                    </Show>
                </div>
            </Show>
        </div>
        <span class="sr-only af-v2-copy-live" role="status" aria-atomic="true">
            {move || copy_live.text.get()}
        </span>
        <Show when=move || !has_messages.get() && !busy.get()>
            <Welcome state=state textarea_ref=welcome_textarea title_ref=welcome_title />
        </Show>
    }
}

#[component]
fn FailureDetail(detail: String) -> impl IntoView {
    let detail_ref = NodeRef::<leptos::html::Pre>::new();
    observe_scrollable_region(detail_ref);
    view! {
        <pre node_ref=detail_ref class="af-code af-v2-failure-detail af-v2-scroll">
            {detail}
        </pre>
    }
}

/// Shared v2 rose error callout rendered either below the populated transcript
/// (indented to the assistant text column) or directly beneath the welcome
/// composer above the suggestion grid.
#[component]
pub(crate) fn FailureCallout(state: ChatState) -> impl IntoView {
    let context = state.context;
    let ChatState {
        failure,
        configure_provider,
        ..
    } = state;
    move || {
        failure.get().map(|failed| {
            let Failure { error, provider } = failed;
            let configurable = error.code.as_deref().and_then(errors::error_key).is_some();
            let detail = errors::detail(&error);
            let target = provider.clone();
            let name = provider.clone();
            view! {
                <div class="af-v2-failure">
                    <div class="af-v2-failure-ico" aria-hidden="true">
                        <Icon name=IconName::CircleAlert />
                    </div>
                    // One alert wraps title and message so both are announced together, once.
                    <div role="alert" class="af-v2-failure-copy">
                        <h3 class="af-v2-failure-title">
                            {move || tt(context, "AiChat.failureTitle")}
                        </h3>
                        <p class="af-v2-failure-msg">
                            {move || errors::user_message(context, &error, &provider)}
                        </p>
                    </div>
                    {detail.map(|detail| view! { <FailureDetail detail=detail /> })}
                    <Show when=move || {
                        configurable
                            && context.is_admin()
                            && context.can_write_area(PeerArea::Settings)
                    }>
                        <div class="af-v2-failure-actions">
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                data-tone="danger"
                                on:click={
                                    let target = target.clone();
                                    move |_| configure_provider.run(target.clone())
                                }
                            >
                                {
                                    let name = name.clone();
                                    move || {
                                        tt_with(
                                            context,
                                            "AiChat.configureProvider",
                                            &[("provider", &provider_label(context, &name))],
                                        )
                                    }
                                }
                                <Icon name=IconName::ArrowRight />
                            </button>
                        </div>
                    </Show>
                </div>
            }
        })
    }
}

/// The last failed send for a populated conversation, rendered under the
/// transcript and aligned to the assistant text column. When the conversation
/// is empty, [`Welcome`] hosts [`FailureCallout`] directly beneath the centered
/// composer instead.
#[component]
pub(crate) fn FailureNotice(state: ChatState) -> impl IntoView {
    let ChatState {
        has_messages,
        busy,
        failure,
        ..
    } = state;
    view! {
        <Show when=move || (has_messages.get() || busy.get()) && failure.with(Option::is_some)>
            <div class="af-v2-failure-wrap">
                <FailureCallout state=state />
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_render_key_stays_stable_for_same_turn_and_changes_on_replacement() {
        let user_a = json!({"role": "user", "text": "Check NVENC", "at": "2026-12-03T10:00:00Z"});
        let user_b = json!({"role": "user", "text": "Check ZFS", "at": "2026-12-03T10:01:00Z"});
        let asst_a =
            json!({"role": "assistant", "text": "Check NVENC", "at": "2026-12-03T10:00:00Z"});

        assert_eq!(
            message_render_key("t1", 0, &user_a),
            message_render_key("t1", 0, &user_a)
        );
        assert_ne!(
            message_render_key("t1", 0, &user_a),
            message_render_key("t1", 0, &user_b)
        );
        assert_ne!(
            message_render_key("t1", 0, &user_a),
            message_render_key("t1", 0, &asst_a)
        );
        assert_ne!(
            message_render_key("t1", 0, &user_a),
            message_render_key("t1", 1, &user_a)
        );
        assert_ne!(
            message_render_key("t1", 0, &user_a),
            message_render_key("t2", 0, &user_a)
        );
    }

    #[test]
    fn stick_to_bottom_tracks_scroll_position_and_preserves_programmatic_echo() {
        // Near bottom boundary (gap <= 120) -> sticks.
        assert!(next_stick_to_bottom_on_scroll(0, 0, 600, None));
        assert!(next_stick_to_bottom_on_scroll(1327, 519, 808, None)); // gap = 0
        assert!(next_stick_to_bottom_on_scroll(1327, 399, 808, None)); // gap = 120 <= 120

        // Scrolled up past threshold (gap > 120) -> unsticks.
        assert!(!next_stick_to_bottom_on_scroll(1327, 398, 808, None)); // gap = 121 > 120
        assert!(!next_stick_to_bottom_on_scroll(1327, 389, 808, None)); // gap = 130 > 120
        assert!(!next_stick_to_bottom_on_scroll(1327, 0, 808, None));
        // Programmatic scroll echo (scrollTop matches target) stays sticky even
        // if async Markdown expanded scrollHeight before the scroll event fired.
        assert!(next_stick_to_bottom_on_scroll(1327, 389, 808, Some(389)));
        // User scrolling away from the programmatic target unsticks immediately.
        assert!(!next_stick_to_bottom_on_scroll(1327, 200, 808, Some(389)));
    }

    #[test]
    fn programmatic_scroll_echo_survives_noop_repin_before_scroll_event() {
        // Initial no-op pin leaves echo unset.
        assert_eq!(next_programmatic_top_after_pin(None, 0, 0), None);
        // Frame 1 rAF pins 0 -> 389, recording the echo.
        let echo = next_programmatic_top_after_pin(None, 0, 389);
        assert_eq!(echo, Some(389));
        // Same-frame ResizeObserver re-pins as a no-op (389 -> 389): must keep Some(389).
        let after_noop = next_programmatic_top_after_pin(echo, 389, 389);
        assert_eq!(after_noop, Some(389));
        // Markdown worker grows scrollHeight 1197 -> 1327 before Frame 2's scroll event fires;
        // the queued scroll event at 389 still matches the preserved echo and stays sticky.
        assert!(next_stick_to_bottom_on_scroll(1327, 389, 808, after_noop));
        // A second moving pin before scroll fires replaces the echo with the new landed top.
        assert_eq!(
            next_programmatic_top_after_pin(after_noop, 389, 519),
            Some(519)
        );
    }

    #[test]
    fn forced_snap_survives_intermediate_layout_clamp() {
        // Thread switch, user send, or leaving welcome are forced transitions.
        assert!(is_forced_snap_transition(true, false, false));
        assert!(is_forced_snap_transition(false, true, false));
        assert!(is_forced_snap_transition(false, false, true));
        assert!(!is_forced_snap_transition(false, false, false));

        // Forced snap pins even if a layout-clamping scroll event cleared stick_to_bottom.
        assert!(should_pin_on_raf(true, false, true));
        assert!(should_pin_on_raf(false, false, true));
        // Regular snap respects user scroll-up (stick_to_bottom == false).
        assert!(!should_pin_on_raf(true, false, false));
        assert!(should_pin_on_raf(true, true, false));
        // No pending snap -> do nothing.
        assert!(!should_pin_on_raf(false, true, false));
        assert!(!should_pin_on_raf(false, false, false));
    }

    #[test]
    fn welcome_focus_mode_covers_rollback_fine_pointer_entry_and_hidden_composer() {
        // Rolled-back first send on same thread arms Rollback on both fine and coarse pointers,
        // including when Settings became read-only (composer still mounted, provider_ready=false).
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::None,
                WelcomeFocusContext {
                    prev: Some(("t1", false)),
                    thread_id: "t1",
                    showing_welcome: true,
                    welcome_has_composer: true,
                    provider_ready: false,
                    catalog_loaded: true,
                    fine_pointer: false,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::Rollback
        );
        // Same rollback transition with composer hidden must not arm focus.
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::None,
                WelcomeFocusContext {
                    prev: Some(("t1", false)),
                    thread_id: "t1",
                    showing_welcome: true,
                    welcome_has_composer: false,
                    provider_ready: false,
                    catalog_loaded: true,
                    fine_pointer: true,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::None
        );
        // Pending focus is cleared if composer hides before mount completes.
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::Rollback,
                WelcomeFocusContext {
                    prev: Some(("t1", true)),
                    thread_id: "t1",
                    showing_welcome: true,
                    welcome_has_composer: false,
                    provider_ready: false,
                    catalog_loaded: true,
                    fine_pointer: true,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::None
        );
        // Initial mount on empty thread arms InitialEntry on fine pointers while catalog loads,
        // stays armed when provider becomes ready, and clears if catalog loads without a provider.
        let armed = next_welcome_focus_mode(
            WelcomeFocusMode::None,
            WelcomeFocusContext {
                prev: None,
                thread_id: "t1",
                showing_welcome: true,
                welcome_has_composer: true,
                provider_ready: false,
                catalog_loaded: false,
                fine_pointer: true,
                selected_empty: false,
            },
        );
        assert_eq!(armed, WelcomeFocusMode::InitialEntry);
        assert_eq!(
            next_welcome_focus_mode(
                armed,
                WelcomeFocusContext {
                    prev: Some(("t1", true)),
                    thread_id: "t1",
                    showing_welcome: true,
                    welcome_has_composer: true,
                    provider_ready: true,
                    catalog_loaded: true,
                    fine_pointer: true,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::InitialEntry
        );
        // Read-only peer finishes loading with no ready provider -> clears stale entry focus.
        assert_eq!(
            next_welcome_focus_mode(
                armed,
                WelcomeFocusContext {
                    prev: Some(("t1", true)),
                    thread_id: "t1",
                    showing_welcome: true,
                    welcome_has_composer: true,
                    provider_ready: false,
                    catalog_loaded: true,
                    fine_pointer: true,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::None
        );
        // Coarse pointer never auto-focuses on initial mount or thread switch.
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::None,
                WelcomeFocusContext {
                    prev: None,
                    thread_id: "t1",
                    showing_welcome: true,
                    welcome_has_composer: true,
                    provider_ready: true,
                    catalog_loaded: true,
                    fine_pointer: false,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::None
        );
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::Rollback,
                WelcomeFocusContext {
                    prev: Some(("t1", false)),
                    thread_id: "t2",
                    showing_welcome: true,
                    welcome_has_composer: true,
                    provider_ready: true,
                    catalog_loaded: true,
                    fine_pointer: false,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::None
        );
        // Starting a new conversation or switching to an empty one on fine pointer arms ThreadEntry.
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::None,
                WelcomeFocusContext {
                    prev: Some(("t1", false)),
                    thread_id: "t2",
                    showing_welcome: true,
                    welcome_has_composer: true,
                    provider_ready: true,
                    catalog_loaded: true,
                    fine_pointer: true,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::ThreadEntry
        );
        // Leaving welcome clears pending focus.
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::ThreadEntry,
                WelcomeFocusContext {
                    prev: Some(("t2", true)),
                    thread_id: "t2",
                    showing_welcome: false,
                    welcome_has_composer: true,
                    provider_ready: true,
                    catalog_loaded: true,
                    fine_pointer: true,
                    selected_empty: false,
                }
            ),
            WelcomeFocusMode::None
        );
    }

    #[test]
    fn history_selection_of_an_empty_thread_always_places_focus_in_the_welcome_view() {
        let base = WelcomeFocusContext {
            prev: Some(("t1", false)),
            thread_id: "t2",
            showing_welcome: true,
            welcome_has_composer: true,
            provider_ready: true,
            catalog_loaded: true,
            fine_pointer: true,
            selected_empty: true,
        };
        // Coarse pointers, a hidden composer and an unready provider still
        // take focus, and so does re-selecting the open empty thread.
        for ctx in [
            base,
            WelcomeFocusContext {
                fine_pointer: false,
                ..base
            },
            WelcomeFocusContext {
                welcome_has_composer: false,
                provider_ready: false,
                ..base
            },
            WelcomeFocusContext {
                prev: Some(("t2", true)),
                ..base
            },
        ] {
            assert_eq!(
                next_welcome_focus_mode(WelcomeFocusMode::None, ctx),
                WelcomeFocusMode::Selection,
                "{ctx:?}"
            );
        }
        // Stays pending on the same thread until the welcome view mounts.
        let waiting = WelcomeFocusContext {
            prev: Some(("t2", true)),
            selected_empty: false,
            ..base
        };
        assert_eq!(
            next_welcome_focus_mode(WelcomeFocusMode::Selection, waiting),
            WelcomeFocusMode::Selection
        );
        // Dropped once the welcome view is gone or another thread opens.
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::Selection,
                WelcomeFocusContext {
                    showing_welcome: false,
                    ..waiting
                }
            ),
            WelcomeFocusMode::None
        );
        assert_eq!(
            next_welcome_focus_mode(
                WelcomeFocusMode::Selection,
                WelcomeFocusContext {
                    thread_id: "t3",
                    fine_pointer: false,
                    ..waiting
                }
            ),
            WelcomeFocusMode::None
        );
    }

    #[test]
    fn history_selection_focuses_the_title_on_coarse_pointers_or_without_a_composer() {
        // Fine or no pointer with a composer: the textarea.
        assert!(!selection_focuses_title(true, false));
        // Coarse pointer or touch mode: the title, so no on-screen keyboard.
        assert!(selection_focuses_title(true, true));
        // No composer shown: always the title.
        assert!(selection_focuses_title(false, false));
        assert!(selection_focuses_title(false, true));
    }

    #[test]
    fn is_empty_thread_matches_only_an_existing_thread_without_messages() {
        let threads = [
            json!({"id": "empty", "messages": []}),
            json!({"id": "full", "messages": [{"role": "user", "text": "hi"}]}),
        ];
        assert!(is_empty_thread(&threads, "empty"));
        assert!(!is_empty_thread(&threads, "full"));
        assert!(!is_empty_thread(&threads, "missing"));
    }

    #[test]
    fn resize_and_effect_stick_helpers_respect_welcome_thread_switch_and_user_scroll_up() {
        // Resize observer pins only when sticky and not on welcome.
        assert!(should_pin_on_resize(true, false));
        assert!(!should_pin_on_resize(false, false));
        assert!(!should_pin_on_resize(true, true));
        assert!(!should_pin_on_resize(false, true));

        // Mount / thread switch / welcome exit always reset stick to true.
        assert!(next_stick_on_effect(false, false, true, false, false, 1200));
        assert!(next_stick_on_effect(false, false, false, true, false, 1200));
        assert!(next_stick_on_effect(false, false, false, false, false, 0));
        assert!(next_stick_on_effect(false, true, false, false, false, 1200));
        // The user's own send always reveals the new turn, even after scrolling up.
        assert!(next_stick_on_effect(false, false, false, false, true, 1200));
        // Same populated thread preserves user scroll-up (false) or sticky (true).
        assert!(!next_stick_on_effect(
            false, false, false, false, false, 1200
        ));
        assert!(next_stick_on_effect(true, false, false, false, false, 1200));
    }

    #[test]
    fn last_assistant_index_stays_on_latest_reply_while_follow_up_user_turn_is_busy() {
        assert_eq!(last_assistant_index(&[]), None);
        assert_eq!(
            last_assistant_index(&[json!({"role": "user", "text": "hi"})]),
            None
        );
        assert_eq!(
            last_assistant_index(&[
                json!({"role": "user", "text": "q1"}),
                json!({"role": "assistant", "text": "a1"}),
            ]),
            Some(1)
        );
        // Follow-up user turn appended while busy: latest assistant is still index 1.
        assert_eq!(
            last_assistant_index(&[
                json!({"role": "user", "text": "q1"}),
                json!({"role": "assistant", "text": "a1"}),
                json!({"role": "user", "text": "q2"}),
            ]),
            Some(1)
        );
        // Second assistant reply arrives: moves to index 3.
        assert_eq!(
            last_assistant_index(&[
                json!({"role": "user", "text": "q1"}),
                json!({"role": "assistant", "text": "a1"}),
                json!({"role": "user", "text": "q2"}),
                json!({"role": "assistant", "text": "a2"}),
            ]),
            Some(3)
        );
    }

    #[test]
    fn indexed_message_cache_only_rehashes_changed_and_appended_turns() {
        let mut cache = IndexedMessageCache::default();
        let q1 = json!({"role": "user", "text": "Check NVENC", "at": "2026-12-03T10:00:00Z"});
        let a1 = json!({"role": "assistant", "text": "All good", "at": "2026-12-03T10:00:05Z"});
        let q2 = json!({"role": "user", "text": "Check ZFS", "at": "2026-12-03T10:01:00Z"});
        let q2_alt =
            json!({"role": "user", "text": "Check ZFS pool", "at": "2026-12-03T10:01:00Z"});

        // Initial populate hashes both messages.
        let (keys_initial, recomputed) = cache.sync("t1", &[q1.clone(), a1.clone()]);
        assert_eq!(recomputed, 2);
        assert_eq!(keys_initial.len(), 2);

        // Re-running with identical slice does zero hashing.
        let (keys_same, recomputed) = cache.sync("t1", &[q1.clone(), a1.clone()]);
        assert_eq!(recomputed, 0);
        assert_eq!(keys_same, keys_initial);

        // Appending a new turn only hashes the new turn.
        let (keys_appended, recomputed) = cache.sync("t1", &[q1.clone(), a1.clone(), q2.clone()]);
        assert_eq!(recomputed, 1);
        assert_eq!(&keys_appended[..2], &keys_initial[..]);
        assert_eq!(keys_appended[2].1, 2);

        // Rolling back the appended turn truncates cleanly with zero hashing.
        let (keys_rolled_back, recomputed) = cache.sync("t1", &[q1.clone(), a1.clone()]);
        assert_eq!(recomputed, 0);
        assert_eq!(keys_rolled_back, keys_initial);

        // Replacing a turn at index 1 only hashes index 1.
        let (keys_replaced, recomputed) = cache.sync("t1", &[q1.clone(), q2_alt.clone()]);
        assert_eq!(recomputed, 1);
        assert_eq!(keys_replaced[0], keys_initial[0]);
        assert_ne!(keys_replaced[1].0, keys_initial[1].0);

        // Switching threads clears the cache and re-hashes the new thread's turns.
        let (keys_other_thread, recomputed) = cache.sync("t2", &[q1, a1]);
        assert_eq!(recomputed, 2);
        assert_ne!(keys_other_thread[0].0, keys_initial[0].0);
    }
}
