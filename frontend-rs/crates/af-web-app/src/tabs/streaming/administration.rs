//! History policies, user bindings, and reviewed administration requests.
use super::common::*;
use super::types::*;
use super::{
    imports::HistoryEventImport, portability::HistoryPortability,
    reconciliation::HistoryReconciliation,
};
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::contracts;
use crate::tabs::l10n::{fmt_label, tt, tt_with, Modal};
use crate::tabs::GrantInvalidationBoundary;
use af_web_core::api::ApiClient;
use af_web_core::draft::FormDraft;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum AdminSection {
    Policy = 0,
    Bindings = 1,
    Imports = 2,
    Portability = 3,
    Reconciliation = 4,
}

impl AdminSection {
    const ALL: [Self; 5] = [
        Self::Policy,
        Self::Bindings,
        Self::Imports,
        Self::Portability,
        Self::Reconciliation,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Policy => "policy",
            Self::Bindings => "bindings",
            Self::Imports => "imports",
            Self::Portability => "portability",
            Self::Reconciliation => "reconciliation",
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "policy" => Some(Self::Policy),
            "bindings" => Some(Self::Bindings),
            "imports" => Some(Self::Imports),
            "portability" => Some(Self::Portability),
            "reconciliation" => Some(Self::Reconciliation),
            _ => None,
        }
    }
}

/// Computes the next active sub-nav section when a `<details>` toggles.
/// - Closing the active section clears it (`None`) unless another open section is supplied via
///   visibility fallback.
/// - Opening a section via an explicit user action (nav click or `<summary>` toggle)
///   activates that section.
/// - Programmatically opening multiple sections (for example expanding all sections at once)
///   keeps the topmost open section active rather than leaving the last one highlighted.
fn next_active_section_on_toggle(
    current: Option<AdminSection>,
    toggled: AdminSection,
    is_open: bool,
    user_initiated: bool,
) -> Option<AdminSection> {
    if !is_open {
        if current == Some(toggled) {
            None
        } else {
            current
        }
    } else if user_initiated {
        Some(toggled)
    } else {
        match current {
            None => Some(toggled),
            Some(existing) if toggled < existing => Some(toggled),
            Some(existing) => Some(existing),
        }
    }
}

/// Picks the open section that the scroll position makes current.
/// - Normally that is the topmost open section that intersects the band below the sticky
///   header.
/// - When the scroller has reached its end (`at_end`), the lowest open intersecting section
///   wins instead: the last sections can never scroll up to the band, so without this rule
///   they could never become current (r4 FC2).
/// - When no open section intersects, returns `None` if every section is closed, or preserves
///   `current` while it remains open (falling back to the topmost open section otherwise).
fn resolve_active_section_from_visibility(
    current: Option<AdminSection>,
    open: &[bool; 5],
    intersecting: &[bool; 5],
    at_end: bool,
) -> Option<AdminSection> {
    let mut in_view = AdminSection::ALL
        .into_iter()
        .filter(|s| open[s.index()] && intersecting[s.index()]);
    let visible = if at_end {
        in_view.next_back()
    } else {
        in_view.next()
    };
    if visible.is_some() {
        return visible;
    }
    if let Some(curr) = current {
        if open[curr.index()] {
            return Some(curr);
        }
    }
    AdminSection::ALL.into_iter().find(|s| open[s.index()])
}

/// The sub-nav's current section, honouring a section pinned by a sub-nav click (r4 A4.1, r5
/// R4.1).
///
/// A click pins the clicked section, so neither the programmatic scroll it triggers nor late
/// observer callbacks can hand the highlight to a neighbouring section. While the pinned
/// section is open it is current, whatever the scroll position says. The pin ends when
/// - the user scrolls: any `scroll` event that is not part of the click's own programmatic
///   scroll (see [`pin_after_scroll_event`]), or a wheel, touch or scroll-key input;
/// - the pinned section is closed, or the user toggles a different section.
///
/// r5 R4.1: the pin is no longer released when the scroll position "agrees" with it. That
/// check ran against stale intersection data right after the jump and released the pin too
/// early (INT1).
///
/// Returns the section to mark current and the pin to keep.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn resolve_active_section_with_pin(
    current: Option<AdminSection>,
    pinned: Option<AdminSection>,
    open: &[bool; 5],
    intersecting: &[bool; 5],
    at_end: bool,
) -> (Option<AdminSection>, Option<AdminSection>) {
    match pinned {
        Some(pin) if open[pin.index()] => (Some(pin), Some(pin)),
        _ => (
            resolve_active_section_from_visibility(current, open, intersecting, at_end),
            None,
        ),
    }
}

/// How long the scroller must stay still before a sub-nav click's programmatic scroll counts as
/// settled when the browser sends no `scrollend` (r5 R4.1).
const SECTION_SETTLE_IDLE_MS: f64 = 150.0;

/// r5 R4.1, the release rule: a `scroll` event while the click's own programmatic scroll is
/// settling keeps the pin; any other `scroll` event (the user dragging the scrollbar, clicking
/// its track, a script scrolling the page) drops it.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn pin_after_scroll_event(pinned: Option<AdminSection>, settling: bool) -> Option<AdminSection> {
    if settling {
        pinned
    } else {
        None
    }
}

/// r6 R4.4: where `scrollend` exists, it ends the settling; this timeout only covers a browser
/// that never sends it for the jump.
#[cfg(any(target_arch = "wasm32", test))]
const SECTION_SETTLE_SAFETY_MS: i32 = 1000;

/// r6 R4.4: what ends a sub-nav click's settling window, decided right after its jump ran.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SectionSettlePlan {
    /// The jump did not move the scroller (the section was already in place): no scroll event
    /// will follow, so the settling ends at once.
    Done,
    /// `scrollend` ends it, with [`SECTION_SETTLE_SAFETY_MS`] as the fallback.
    ScrollEnd,
    /// No `scrollend`: the scroll-idle rule, armed in the next animation frame, after the
    /// jump's own `scroll` event has been dispatched.
    Idle,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn section_settle_plan(
    scroll_top_before: f64,
    scroll_top_after: f64,
    has_scrollend: bool,
) -> SectionSettlePlan {
    if (scroll_top_after - scroll_top_before).abs() < 0.5 {
        SectionSettlePlan::Done
    } else if has_scrollend {
        SectionSettlePlan::ScrollEnd
    } else {
        SectionSettlePlan::Idle
    }
}

/// r5 R4.1: given how long the scroller has been idle, `None` once the programmatic scroll has
/// settled, otherwise the milliseconds to wait before checking again.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn section_settle_wait_ms(idle_ms: f64) -> Option<i32> {
    let remaining = SECTION_SETTLE_IDLE_MS - idle_ms.max(0.0);
    // Sub-millisecond leftovers count as settled; the timer cannot wait for them anyway.
    (remaining >= 1.0).then(|| remaining.ceil() as i32)
}

/// r5 R4.1: where a section jumped to with `scroll_into_view` lands, below the scroller's top
/// edge: the scroller's `scroll-padding-top` plus the section's own `scroll-margin-top`. The
/// observer band starts there, so the natural pick after a jump is the clicked section.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn section_landing_offset(scroll_padding_top_px: f64, scroll_margin_top_px: f64) -> f64 {
    (scroll_padding_top_px + scroll_margin_top_px).max(0.0)
}

/// Parses a computed CSS length such as `"104px"` (the section's `scroll-margin-top`) into
/// pixels; a negative length is kept (r6 R4.11: the margin is -16px, so a section lands 16px
/// below the app header). Anything else falls back to `fallback`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn parse_css_px(value: &str, fallback: f64) -> f64 {
    value
        .trim()
        .strip_suffix("px")
        .and_then(|px| px.trim().parse::<f64>().ok())
        .filter(|px| px.is_finite())
        .unwrap_or(fallback)
}

/// The observer's `rootMargin`: its top edge sits on the sticky offset, so a section scrolled
/// behind the app header counts as out of view (r4 A4.2).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn section_observer_root_margin(top_offset_px: f64) -> String {
    format!("-{}px 0px 0px 0px", top_offset_px.round())
}

/// Keys that scroll the page when they are not typed into a field.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn is_scroll_key(key: &str) -> bool {
    matches!(
        key,
        "PageUp" | "PageDown" | "ArrowUp" | "ArrowDown" | "Home" | "End" | " " | "Spacebar"
    )
}

#[cfg(target_arch = "wasm32")]
mod observer_ffi {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = IntersectionObserver)]
        pub type JsIntersectionObserver;

        #[wasm_bindgen(constructor, catch, js_class = "IntersectionObserver")]
        pub fn new(
            callback: &js_sys::Function,
            options: &JsValue,
        ) -> Result<JsIntersectionObserver, JsValue>;

        #[wasm_bindgen(method, js_class = "IntersectionObserver")]
        pub fn observe(this: &JsIntersectionObserver, target: &web_sys::Element);

        #[wasm_bindgen(method, js_class = "IntersectionObserver")]
        pub fn disconnect(this: &JsIntersectionObserver);

        #[wasm_bindgen(js_name = IntersectionObserverEntry)]
        pub type JsIntersectionObserverEntry;

        #[wasm_bindgen(method, getter, js_name = isIntersecting)]
        pub fn is_intersecting(this: &JsIntersectionObserverEntry) -> bool;

        #[wasm_bindgen(method, getter)]
        pub fn target(this: &JsIntersectionObserverEntry) -> web_sys::Element;
    }
}

#[cfg(target_arch = "wasm32")]
type EventClosure = wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>;

#[cfg(target_arch = "wasm32")]
struct SectionObserverHandle {
    observer: observer_ffi::JsIntersectionObserver,
    _callback: wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
    /// `(target, event type, listener)`, removed again in [`SectionObserverHandle::detach`].
    listeners: Vec<(web_sys::EventTarget, &'static str, EventClosure)>,
}

#[cfg(target_arch = "wasm32")]
impl SectionObserverHandle {
    fn detach(self) {
        self.observer.disconnect();
        for (target, kind, listener) in &self.listeners {
            let _ =
                target.remove_event_listener_with_callback(kind, listener.as_ref().unchecked_ref());
        }
    }
}

/// Whether the admin scroller has been scrolled all the way to its end. A page that does not
/// scroll at all is at its start, not its end, so it keeps the topmost rule.
#[cfg(target_arch = "wasm32")]
fn scroller_at_end(root: Option<&web_sys::Element>) -> bool {
    let (top, client, total) = match root {
        Some(el) => (
            f64::from(el.scroll_top()),
            f64::from(el.client_height()),
            f64::from(el.scroll_height()),
        ),
        None => {
            let Some(window) = web_sys::window() else {
                return false;
            };
            let Some(doc) = window.document().and_then(|d| d.document_element()) else {
                return false;
            };
            (
                window.scroll_y().unwrap_or(0.0),
                f64::from(doc.client_height()),
                f64::from(doc.scroll_height()),
            )
        }
    };
    top > 0.0 && top + client >= total - 2.0
}

/// Runs a sub-nav click's jump (its argument) inside a settling window (r5 R4.1, r6 R4.4).
/// Installed by `attach_section_observer`; `None` until the observer is attached (and always on
/// the host), when the caller runs the jump itself.
type BeginSectionSettle = StoredValue<Option<std::rc::Rc<dyn Fn(&dyn Fn())>>, LocalStorage>;

/// The settling state of a sub-nav click's programmatic scroll (r5 R4.1).
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
struct SectionSettle {
    settling: std::rc::Rc<std::cell::Cell<bool>>,
    /// `Date.now()` of the click or of the latest `scroll` event while settling.
    last_activity_ms: std::rc::Rc<std::cell::Cell<f64>>,
    /// r6 R4.4: one per click, so a timer armed for an earlier click never ends a later one.
    generation: std::rc::Rc<std::cell::Cell<u32>>,
}

#[cfg(target_arch = "wasm32")]
impl SectionSettle {
    fn is_current(&self, generation: u32) -> bool {
        self.settling.get() && self.generation.get() == generation
    }
}

/// Re-checks the scroll-idle fallback until the scroll settles; `finish` ends the settling.
#[cfg(target_arch = "wasm32")]
fn schedule_section_settle_check(
    settle: SectionSettle,
    generation: u32,
    finish: std::rc::Rc<dyn Fn()>,
    delay_ms: i32,
) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let callback = wasm_bindgen::closure::Closure::once_into_js(move || {
        if !settle.is_current(generation) {
            return;
        }
        let idle = js_sys::Date::now() - settle.last_activity_ms.get();
        match section_settle_wait_ms(idle) {
            None => finish(),
            Some(wait) => schedule_section_settle_check(settle, generation, finish, wait),
        }
    });
    let _ = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(callback.unchecked_ref(), delay_ms);
}

/// The admin scroller's `scrollTop` (the window's `scrollY` without a scroller element).
#[cfg(target_arch = "wasm32")]
fn scroller_top(root: Option<&web_sys::Element>) -> f64 {
    match root {
        Some(el) => f64::from(el.scroll_top()),
        None => web_sys::window()
            .and_then(|window| window.scroll_y().ok())
            .unwrap_or(0.0),
    }
}

#[cfg(target_arch = "wasm32")]
fn attach_section_observer(
    section_refs: [NodeRef<leptos::html::Details>; 5],
    open_sections: StoredValue<[bool; 5], LocalStorage>,
    intersecting_sections: StoredValue<[bool; 5], LocalStorage>,
    pinned_section: StoredValue<Option<AdminSection>, LocalStorage>,
    begin_settle: BeginSectionSettle,
    active_section: RwSignal<Option<AdminSection>>,
) -> Option<SectionObserverHandle> {
    use std::cell::Cell;
    use std::rc::Rc;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsValue;

    let mut elements = Vec::with_capacity(5);
    for node_ref in section_refs {
        let el = node_ref.get()?;
        elements.push(el);
    }
    let window = web_sys::window()?;

    let options = js_sys::Object::new();
    let root_el = window.document().and_then(|d| {
        d.query_selector("main[data-scroller=\"main\"]")
            .ok()
            .flatten()
    });
    let root = root_el.clone().map(JsValue::from).unwrap_or(JsValue::NULL);
    let _ = js_sys::Reflect::set(&options, &JsValue::from_str("root"), &root);
    // r5 R4.1 (A4.2): the band's top edge is where `scroll_into_view` lands a section: the
    // scroller's `scroll-padding-top` (the app header, 5.5rem or 4.5rem) plus the section's own
    // `scroll-margin-top` (r6 R4.11: -16px, so the line is 72px, 16px below the app bar and
    // level with the stuck sub-nav; 12px at <=767px). Both are read now, not hard-coded, so the
    // band follows the root font size and the phone values. A clicked section's top therefore
    // sits exactly on the band, and the scroll position's own pick agrees with the click.
    let computed_px = |el: &web_sys::Element, property: &str, fallback: f64| {
        window
            .get_computed_style(el)
            .ok()
            .flatten()
            .and_then(|style| style.get_property_value(property).ok())
            .map(|value| parse_css_px(&value, fallback))
            .unwrap_or(fallback)
    };
    let scroll_padding_top = root_el
        .as_ref()
        .map(|el| computed_px(el, "scroll-padding-top", 88.0))
        .unwrap_or(0.0);
    let scroll_margin_top = computed_px(elements[0].as_ref(), "scroll-margin-top", -16.0);
    let _ = js_sys::Reflect::set(
        &options,
        &JsValue::from_str("rootMargin"),
        &JsValue::from_str(&section_observer_root_margin(section_landing_offset(
            scroll_padding_top,
            scroll_margin_top,
        ))),
    );
    let _ = js_sys::Reflect::set(
        &options,
        &JsValue::from_str("threshold"),
        &JsValue::from_f64(0.0),
    );

    // Re-derives the current section from the stored open/intersecting state.
    let recompute: Rc<dyn Fn()> = {
        let root_el = root_el.clone();
        Rc::new(move || {
            let (Some(open), Some(intersecting), Some(pinned)) = (
                open_sections.try_get_value(),
                intersecting_sections.try_get_value(),
                pinned_section.try_get_value(),
            ) else {
                return;
            };
            let Some(current) = active_section.try_get_untracked() else {
                return;
            };
            let at_end = scroller_at_end(root_el.as_ref());
            let (next, pin) =
                resolve_active_section_with_pin(current, pinned, &open, &intersecting, at_end);
            pinned_section.try_set_value(pin);
            if next != current {
                active_section.try_set(next);
            }
        })
    };

    // r5 R4.1: a sub-nav click's programmatic scroll is "settling" from the click until it is
    // done. While it settles, intersection recomputes are skipped (their data may predate the
    // jump) and its `scroll` events keep the pin. Afterwards the first `scroll` event drops the
    // pin. r6 R4.4: what "done" means is decided after the jump ran (`section_settle_plan`):
    // at once when the scroller did not move; on `scrollend` (1s safety timeout) where the
    // browser has it; otherwise after `SECTION_SETTLE_IDLE_MS` without scroll events, counted
    // from the next animation frame, after the jump's own `scroll` event. On a loaded host the
    // click's task can outlast 150ms, so a timer armed before the jump could end the settling
    // first and let the jump's `scroll` event drop the pin.
    let settle = SectionSettle {
        settling: Rc::new(Cell::new(false)),
        last_activity_ms: Rc::new(Cell::new(0.0)),
        generation: Rc::new(Cell::new(0)),
    };
    let has_scrollend =
        js_sys::Reflect::has(&window, &JsValue::from_str("onscrollend")).unwrap_or(false);
    let finish_settle: Rc<dyn Fn()> = {
        let settling = Rc::clone(&settle.settling);
        let recompute = Rc::clone(&recompute);
        Rc::new(move || {
            if settling.replace(false) {
                recompute();
            }
        })
    };
    {
        let settle = settle.clone();
        let finish = Rc::clone(&finish_settle);
        let root_el = root_el.clone();
        let window = window.clone();
        begin_settle.try_set_value(Some(Rc::new(move |jump: &dyn Fn()| {
            let generation = settle.generation.get().wrapping_add(1);
            settle.generation.set(generation);
            settle.settling.set(true);
            settle.last_activity_ms.set(js_sys::Date::now());
            let before = scroller_top(root_el.as_ref());
            jump();
            let after = scroller_top(root_el.as_ref());
            match section_settle_plan(before, after, has_scrollend) {
                // Nothing moved, and no observer callback can have been skipped inside this
                // synchronous click, so end settling without a recompute: `open_sections` is not
                // refreshed until the `toggle` event, and resolving against it now would drop the
                // pin of the section this click just opened.
                SectionSettlePlan::Done => settle.settling.set(false),
                SectionSettlePlan::ScrollEnd => {
                    let settle = settle.clone();
                    let finish = Rc::clone(&finish);
                    let safety = Closure::once_into_js(move || {
                        if settle.is_current(generation) {
                            finish();
                        }
                    });
                    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                        safety.unchecked_ref(),
                        SECTION_SETTLE_SAFETY_MS,
                    );
                }
                SectionSettlePlan::Idle => {
                    let settle = settle.clone();
                    let finish = Rc::clone(&finish);
                    let arm = Closure::once_into_js(move || {
                        if !settle.is_current(generation) {
                            return;
                        }
                        settle.last_activity_ms.set(js_sys::Date::now());
                        let wait = SECTION_SETTLE_IDLE_MS as i32;
                        schedule_section_settle_check(settle, generation, finish, wait);
                    });
                    let _ = window.request_animation_frame(arm.unchecked_ref());
                }
            }
        }) as Rc<dyn Fn(&dyn Fn())>));
    }

    let callback = {
        let recompute = Rc::clone(&recompute);
        let settling = Rc::clone(&settle.settling);
        Closure::<dyn FnMut(js_sys::Array)>::new(move |entries: js_sys::Array| {
            let mut live_open = [false; 5];
            for (idx, node_ref) in section_refs.iter().enumerate() {
                if let Some(el) = node_ref.get_untracked() {
                    live_open[idx] = el.open();
                }
            }
            let Some(mut intersecting) = intersecting_sections.try_get_value() else {
                return;
            };
            for value in entries.iter() {
                let entry: observer_ffi::JsIntersectionObserverEntry = value.unchecked_into();
                if let Some(section) = entry
                    .target()
                    .get_attribute("data-admin-section")
                    .as_deref()
                    .and_then(AdminSection::from_key)
                {
                    intersecting[section.index()] = entry.is_intersecting();
                }
            }
            open_sections.try_set_value(live_open);
            intersecting_sections.try_set_value(intersecting);
            // r5 R4.1: keep the data, but let the settled scroll decide.
            if !settling.get() {
                recompute();
            }
        })
    };

    let observer =
        observer_ffi::JsIntersectionObserver::new(callback.as_ref().unchecked_ref(), &options)
            .ok()?;
    for el in &elements {
        observer.observe(el.as_ref());
    }

    let mut listeners: Vec<(web_sys::EventTarget, &'static str, EventClosure)> = Vec::new();
    let scroll_target: web_sys::EventTarget = match root_el.as_ref() {
        Some(el) => el.clone().into(),
        None => window.clone().into(),
    };
    // Every scroll: while settling it only extends the idle fallback. Otherwise it ends any pin
    // (r5 R4.1: scrollbar drags and track clicks fire no wheel, touch or key event), and
    // reaching or leaving the scroller's end re-resolves the section, because that changes the
    // selection rule without any intersection change.
    {
        let recompute = Rc::clone(&recompute);
        let root_el = root_el.clone();
        let settle = settle.clone();
        let was_at_end = Cell::new(scroller_at_end(root_el.as_ref()));
        let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
            let at_end = scroller_at_end(root_el.as_ref());
            let flipped = at_end != was_at_end.replace(at_end);
            let settling = settle.settling.get();
            if settling {
                settle.last_activity_ms.set(js_sys::Date::now());
                return;
            }
            let Some(pinned) = pinned_section.try_get_value() else {
                return;
            };
            let next_pin = pin_after_scroll_event(pinned, settling);
            if next_pin != pinned {
                pinned_section.try_set_value(next_pin);
                recompute();
            } else if flipped {
                recompute();
            }
        });
        let _ = scroll_target
            .add_event_listener_with_callback("scroll", listener.as_ref().unchecked_ref());
        listeners.push((scroll_target.clone(), "scroll", listener));
    }
    // `scrollend` ends the settling as soon as the browser reports the jump done.
    {
        let finish = Rc::clone(&finish_settle);
        let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
            finish();
        });
        let _ = scroll_target
            .add_event_listener_with_callback("scrollend", listener.as_ref().unchecked_ref());
        listeners.push((scroll_target, "scrollend", listener));
    }
    // r4 A4.1: a user scroll input (wheel, touch, or a scroll key outside a field) ends the pin
    // at once, even mid-jump, and with it the settling.
    let window_target: web_sys::EventTarget = window.clone().into();
    for kind in ["wheel", "touchmove", "keydown"] {
        let recompute = Rc::clone(&recompute);
        let settling = Rc::clone(&settle.settling);
        let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            if kind == "keydown" {
                let Some(key_event) = event.dyn_ref::<web_sys::KeyboardEvent>() else {
                    return;
                };
                let in_field = event
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                    .is_some_and(|el| {
                        el.closest("input, textarea, select, [contenteditable]")
                            .ok()
                            .flatten()
                            .is_some()
                    });
                if in_field || !is_scroll_key(&key_event.key()) {
                    return;
                }
            }
            let was_settling = settling.replace(false);
            if pinned_section.try_get_value().flatten().is_some() {
                pinned_section.try_set_value(None);
                recompute();
            } else if was_settling {
                recompute();
            }
        });
        let _ =
            window_target.add_event_listener_with_callback(kind, listener.as_ref().unchecked_ref());
        listeners.push((window_target.clone(), kind, listener));
    }

    Some(SectionObserverHandle {
        observer,
        _callback: callback,
        listeners,
    })
}

fn open_admin_section(
    section: AdminSection,
    active: RwSignal<Option<AdminSection>>,
    pinned: StoredValue<Option<AdminSection>, LocalStorage>,
    begin_settle: BeginSectionSettle,
    user_toggled: RwSignal<Option<AdminSection>>,
    target: NodeRef<leptos::html::Details>,
) {
    active.set(Some(section));
    // r4 A4.1: the clicked section stays current through the scroll below, and after it until
    // the user scrolls.
    pinned.set_value(Some(section));
    let jump = move || {
        if let Some(el) = target.get() {
            if !el.open() {
                user_toggled.set(Some(section));
                el.set_open(true);
            }
            el.scroll_into_view();
            if let Ok(Some(summary)) = el.query_selector(":scope > summary") {
                if let Ok(html_summary) = summary.dyn_into::<web_sys::HtmlElement>() {
                    let _ = html_summary.focus();
                }
            }
        }
    };
    // r5 R4.1, r6 R4.4: everything the jump causes (scroll events, observer callbacks) belongs
    // to the click until the scroll settles; the settling's end is armed after the jump.
    match begin_settle.get_value() {
        Some(begin) => begin(&jump),
        None => jump(),
    }
}

fn handle_section_toggle(
    section: AdminSection,
    active: RwSignal<Option<AdminSection>>,
    pinned: StoredValue<Option<AdminSection>, LocalStorage>,
    user_toggled: RwSignal<Option<AdminSection>>,
    open_sections: StoredValue<[bool; 5], LocalStorage>,
    intersecting_sections: StoredValue<[bool; 5], LocalStorage>,
    ev: web_sys::Event,
) {
    if let Some(el) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlDetailsElement>().ok())
    {
        let user_initiated = user_toggled.get_untracked() == Some(section);
        if user_initiated {
            user_toggled.set(None);
        }
        let is_open = el.open();
        // The user acting on another section, or closing the pinned one, ends the pin.
        let pin = pinned.get_value();
        if pin.is_some_and(|pin| (user_initiated && pin != section) || (!is_open && pin == section))
        {
            pinned.set_value(None);
        }
        let mut open = open_sections.get_value();
        open[section.index()] = is_open;
        open_sections.set_value(open);
        let intersecting = intersecting_sections.get_value();
        active.update(|current| {
            let next = next_active_section_on_toggle(*current, section, is_open, user_initiated);
            *current = if !is_open && next.is_none() {
                resolve_active_section_from_visibility(None, &open, &intersecting, false)
            } else {
                next
            };
        });
    }
}

#[component]
pub(super) fn HistoryAdministration(
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let active_section = RwSignal::new(None::<AdminSection>);
    let user_toggled = RwSignal::new(None::<AdminSection>);
    let open_sections = StoredValue::new_local([false; 5]);
    let intersecting_sections = StoredValue::new_local([false; 5]);
    // r4 A4.1: a sub-nav click pins its section until the next user scroll.
    let pinned_section = StoredValue::new_local(None::<AdminSection>);
    // r5 R4.1: set by the section observer; starts a click's settling window.
    let begin_settle: BeginSectionSettle = StoredValue::new_local(None);
    let nav_ref = NodeRef::<leptos::html::Nav>::new();
    let policy_ref = NodeRef::<leptos::html::Details>::new();
    let bindings_ref = NodeRef::<leptos::html::Details>::new();
    let imports_ref = NodeRef::<leptos::html::Details>::new();
    let portability_ref = NodeRef::<leptos::html::Details>::new();
    let reconciliation_ref = NodeRef::<leptos::html::Details>::new();
    #[cfg(target_arch = "wasm32")]
    {
        Effect::new(move |_| {
            let Some(_active) = active_section.get() else {
                return;
            };
            let Some(window) = web_sys::window() else {
                return;
            };
            let wide = window
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(1440.0);
            if wide > 640.0 {
                return;
            }
            if let Some(nav) = nav_ref.get() {
                if let Ok(Some(item)) =
                    nav.query_selector(".af-st-admin-nav-item[data-active=\"true\"]")
                {
                    let options = web_sys::ScrollIntoViewOptions::new();
                    options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
                    item.scroll_into_view_with_scroll_into_view_options(&options);
                }
            }
        });
        let section_refs = [
            policy_ref,
            bindings_ref,
            imports_ref,
            portability_ref,
            reconciliation_ref,
        ];
        let observer_handle = StoredValue::new_local(None::<SectionObserverHandle>);
        Effect::new(move |_| {
            if observer_handle.with_value(Option::is_some) {
                return;
            }
            if let Some(handle) = attach_section_observer(
                section_refs,
                open_sections,
                intersecting_sections,
                pinned_section,
                begin_settle,
                active_section,
            ) {
                observer_handle.set_value(Some(handle));
            }
        });
        on_cleanup(move || {
            observer_handle.update_value(|slot| {
                if let Some(handle) = slot.take() {
                    handle.detach();
                }
            });
        });
    }
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let can_read_users = Signal::derive(move || context.can_read_area(PeerArea::Users));
    let status = use_api_when(
        can_read_services,
        Signal::derive(|| "/api/v1/admin/streaming/imports/status".to_string()),
    );
    let policies = use_api_when(
        can_read_settings,
        Signal::derive(|| "/api/v1/admin/streaming/policies".to_string()),
    );
    let links = use_api_when(
        can_read_users,
        Signal::derive(|| "/api/v1/admin/streaming/user-links".to_string()),
    );
    let changed = Callback::new(move |(): ()| {
        if context.can_read_area_untracked(PeerArea::Services) {
            status.refresh();
        }
        if context.can_read_area_untracked(PeerArea::Settings) {
            policies.refresh();
        }
        if context.can_read_area_untracked(PeerArea::Users) {
            links.refresh();
        }
        on_changed.run(());
    });
    let decoded_policy =
        Signal::derive(move || contracts::decode::<TrackingPolicy>(&policies.data.get()));
    let decoded_links =
        Signal::derive(move || contracts::decode::<UserBindings>(&links.data.get()));
    view! {
        <section class="af-section af-st-admin-root min-w-0 max-w-full">
            <h2 class="sr-only">{move || tt(context, "History administration")}</h2>
            <p class="af-v2-meta af-st-admin-intro">
                {move || tt(
                    context,
                    "Administrative imports preserve provenance and stable server/user identities. Review every mutation before applying it.",
                )}
            </p>
            <div class="af-st-admin">
                <nav
                    node_ref=nav_ref
                    class="af-st-admin-nav"
                    aria-label=move || tt(context, "History administration")
                >
                    <button
                        type="button"
                        class="af-st-admin-nav-item"
                        data-active=move || (active_section.get() == Some(AdminSection::Policy)).to_string()
                        aria-current=move || {
                            (active_section.get() == Some(AdminSection::Policy)).then_some("location")
                        }
                        on:click=move |_| {
                            open_admin_section(AdminSection::Policy, active_section, pinned_section, begin_settle, user_toggled, policy_ref)
                        }
                    >
                        <Icon name=IconName::SlidersHorizontal />
                        <span>{move || tt(context, "Tracking policy")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-st-admin-nav-item"
                        data-active=move || (active_section.get() == Some(AdminSection::Bindings)).to_string()
                        aria-current=move || {
                            (active_section.get() == Some(AdminSection::Bindings)).then_some("location")
                        }
                        on:click=move |_| {
                            open_admin_section(AdminSection::Bindings, active_section, pinned_section, begin_settle, user_toggled, bindings_ref)
                        }
                    >
                        <Icon name=IconName::Users />
                        <span>{move || tt(context, "User bindings")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-st-admin-nav-item"
                        data-active=move || (active_section.get() == Some(AdminSection::Imports)).to_string()
                        aria-current=move || {
                            (active_section.get() == Some(AdminSection::Imports)).then_some("location")
                        }
                        on:click=move |_| {
                            open_admin_section(AdminSection::Imports, active_section, pinned_section, begin_settle, user_toggled, imports_ref)
                        }
                    >
                        <Icon name=IconName::Upload />
                        <span>{move || tt(context, "Import events")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-st-admin-nav-item"
                        data-active=move || (active_section.get() == Some(AdminSection::Portability)).to_string()
                        aria-current=move || {
                            (active_section.get() == Some(AdminSection::Portability)).then_some("location")
                        }
                        on:click=move |_| {
                            open_admin_section(AdminSection::Portability, active_section, pinned_section, begin_settle, user_toggled, portability_ref)
                        }
                    >
                        <Icon name=IconName::Archive />
                        <span>{move || tt(context, "Archive and restore")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-st-admin-nav-item"
                        data-active=move || (active_section.get() == Some(AdminSection::Reconciliation)).to_string()
                        aria-current=move || {
                            (active_section.get() == Some(AdminSection::Reconciliation)).then_some("location")
                        }
                        on:click=move |_| {
                            open_admin_section(AdminSection::Reconciliation, active_section, pinned_section, begin_settle, user_toggled, reconciliation_ref)
                        }
                    >
                        <Icon name=IconName::GitMerge />
                        <span>{move || tt(context, "Reconciliation")}</span>
                    </button>
                </nav>
                <div class="af-st-admin-content">
                    {move || {
                        status.error.get().map(|e| {
                            view! {
                                <div role="alert" class="af-v2-callout" data-tone="bad">
                                    <div class="af-v2-callout-title">
                                        <Icon name=IconName::CircleAlert />
                                        <span>{move || tt(context, &e.message)}</span>
                                    </div>
                                </div>
                            }
                        })
                    }}
                    <details
                        node_ref=policy_ref
                        data-admin-section=AdminSection::Policy.key()
                        class="af-v2-panel af-v2-panel--pad af-v2-disclosure af-st-admin-section"
                        on:toggle=move |ev| {
                            handle_section_toggle(
                                AdminSection::Policy,
                                active_section,
                                pinned_section,
                                user_toggled,
                                open_sections,
                                intersecting_sections,
                                ev,
                            )
                        }
                    >
                        <summary
                            class="af-disclosure af-v2-panel-head af-st-admin-summary"
                            on:click=move |_| user_toggled.set(Some(AdminSection::Policy))
                        >
                            <Icon name=IconName::ChevronDown class="af-st-chev" />
                            <span>{move || tt(context, "Tracking policy and exclusions")}</span>
                        </summary>
                        <div class="af-st-admin-body">
                            <Show when=move || !can_read_settings.get()>
                                <div role="status" class="af-v2-callout" data-tone="warn">
                                    <div class="af-v2-callout-title">
                                        <Icon name=IconName::ShieldAlert />
                                        <span>
                                            {move || {
                                                context
                                                    .area_block_reason(PeerArea::Settings, false)
                                                    .unwrap_or_default()
                                            }}
                                        </span>
                                    </div>
                                </div>
                            </Show>
                            {move || {
                                policies.error.get().map(|e| {
                                    view! {
                                        <div role="alert" class="af-v2-callout" data-tone="bad">
                                            <div class="af-v2-callout-title">
                                                <Icon name=IconName::CircleAlert />
                                                <span>{move || tt(context, &e.message)}</span>
                                            </div>
                                        </div>
                                    }
                                })
                            }}
                            <GrantInvalidationBoundary areas=&[PeerArea::Settings]>
                                <StructuredPolicyEditor policy=decoded_policy on_changed=changed />
                            </GrantInvalidationBoundary>
                        </div>
                    </details>
                    <details
                        node_ref=bindings_ref
                        data-admin-section=AdminSection::Bindings.key()
                        class="af-v2-panel af-v2-panel--pad af-v2-disclosure af-st-admin-section"
                        on:toggle=move |ev| {
                            handle_section_toggle(
                                AdminSection::Bindings,
                                active_section,
                                pinned_section,
                                user_toggled,
                                open_sections,
                                intersecting_sections,
                                ev,
                            )
                        }
                    >
                        <summary
                            class="af-disclosure af-v2-panel-head af-st-admin-summary"
                            on:click=move |_| user_toggled.set(Some(AdminSection::Bindings))
                        >
                            <Icon name=IconName::ChevronDown class="af-st-chev" />
                            <span>{move || tt(context, "Explicit provider user bindings")}</span>
                        </summary>
                        <div class="af-st-admin-body">
                            <Show when=move || !can_read_users.get()>
                                <div role="status" class="af-v2-callout" data-tone="warn">
                                    <div class="af-v2-callout-title">
                                        <Icon name=IconName::ShieldAlert />
                                        <span>
                                            {move || {
                                                context
                                                    .area_block_reason(PeerArea::Users, false)
                                                    .unwrap_or_default()
                                            }}
                                        </span>
                                    </div>
                                </div>
                            </Show>
                            {move || {
                                links.error.get().map(|e| {
                                    view! {
                                        <div role="alert" class="af-v2-callout" data-tone="bad">
                                            <div class="af-v2-callout-title">
                                                <Icon name=IconName::CircleAlert />
                                                <span>{move || tt(context, &e.message)}</span>
                                            </div>
                                        </div>
                                    }
                                })
                            }}
                            <p class="af-v2-hint">
                                {move || tt(
                                    context,
                                    "Bindings require afUserId, provider, serverId and providerUserId. Display names are never used for identity matching.",
                                )}
                            </p>
                            <GrantInvalidationBoundary areas=&[PeerArea::Users]>
                                <StructuredUserBindingsEditor
                                    links=decoded_links
                                    servers
                                    on_changed=changed
                                />
                            </GrantInvalidationBoundary>
                        </div>
                    </details>
                    <details
                        node_ref=imports_ref
                        data-admin-section=AdminSection::Imports.key()
                        class="af-v2-panel af-v2-panel--pad af-v2-disclosure af-st-admin-section"
                        on:toggle=move |ev| {
                            handle_section_toggle(
                                AdminSection::Imports,
                                active_section,
                                pinned_section,
                                user_toggled,
                                open_sections,
                                intersecting_sections,
                                ev,
                            )
                        }
                    >
                        <summary
                            class="af-disclosure af-v2-panel-head af-st-admin-summary"
                            on:click=move |_| user_toggled.set(Some(AdminSection::Imports))
                        >
                            <Icon name=IconName::ChevronDown class="af-st-chev" />
                            <span>{move || tt(context, "Jellystat / Tautulli / JSON event import")}</span>
                        </summary>
                        <div class="af-st-admin-body">
                            <Show when=move || !can_read_services.get()>
                                <div role="status" class="af-v2-callout" data-tone="warn">
                                    <div class="af-v2-callout-title">
                                        <Icon name=IconName::ShieldAlert />
                                        <span>
                                            {move || {
                                                context
                                                    .area_block_reason(PeerArea::Services, false)
                                                    .unwrap_or_default()
                                            }}
                                        </span>
                                    </div>
                                </div>
                            </Show>
                            <GrantInvalidationBoundary areas=&[PeerArea::Services]>
                                <HistoryEventImport
                                    servers
                                    status=Signal::derive(move || status.data.get())
                                    on_changed=changed
                                />
                            </GrantInvalidationBoundary>
                        </div>
                    </details>
                    <details
                        node_ref=portability_ref
                        data-admin-section=AdminSection::Portability.key()
                        class="af-v2-panel af-v2-panel--pad af-v2-disclosure af-st-admin-section"
                        on:toggle=move |ev| {
                            handle_section_toggle(
                                AdminSection::Portability,
                                active_section,
                                pinned_section,
                                user_toggled,
                                open_sections,
                                intersecting_sections,
                                ev,
                            )
                        }
                    >
                        <summary
                            class="af-disclosure af-v2-panel-head af-st-admin-summary"
                            on:click=move |_| user_toggled.set(Some(AdminSection::Portability))
                        >
                            <Icon name=IconName::ChevronDown class="af-st-chev" />
                            <span>{move || tt(context, "Portable archive export / restore")}</span>
                        </summary>
                        <div class="af-st-admin-body">
                            <GrantInvalidationBoundary areas=&[PeerArea::Settings]>
                                <HistoryPortability on_changed=changed />
                            </GrantInvalidationBoundary>
                        </div>
                    </details>
                    <details
                        node_ref=reconciliation_ref
                        data-admin-section=AdminSection::Reconciliation.key()
                        class="af-v2-panel af-v2-panel--pad af-v2-disclosure af-st-admin-section"
                        on:toggle=move |ev| {
                            handle_section_toggle(
                                AdminSection::Reconciliation,
                                active_section,
                                pinned_section,
                                user_toggled,
                                open_sections,
                                intersecting_sections,
                                ev,
                            )
                        }
                    >
                        <summary
                            class="af-disclosure af-v2-panel-head af-st-admin-summary"
                            on:click=move |_| user_toggled.set(Some(AdminSection::Reconciliation))
                        >
                            <Icon name=IconName::ChevronDown class="af-st-chev" />
                            <span>{move || tt(context, "Legacy history reconciliation")}</span>
                        </summary>
                        <div class="af-st-admin-body">
                            <GrantInvalidationBoundary areas=&[PeerArea::Services]>
                                <HistoryReconciliation on_changed=changed />
                            </GrantInvalidationBoundary>
                        </div>
                    </details>
                </div>
            </div>
        </section>
    }
}

fn validate_policy_payload(
    minimum_watch_raw: &str,
    reconnect_window_raw: &str,
    excluded_users_raw: &str,
    excluded_libraries_raw: &str,
) -> Result<Value, String> {
    let minimum: i64 = minimum_watch_raw
        .trim()
        .parse()
        .map_err(|_| "minimumWatchSecs must be an integer between 0 and 86400.".to_string())?;
    let reconnect: i64 = reconnect_window_raw
        .trim()
        .parse()
        .map_err(|_| "reconnectWindowSecs must be an integer between 0 and 3600.".to_string())?;
    if !(0..=86400).contains(&minimum) {
        return Err("minimumWatchSecs must be an integer between 0 and 86400.".into());
    }
    if !(0..=3600).contains(&reconnect) {
        return Err("reconnectWindowSecs must be an integer between 0 and 3600.".into());
    }
    let parse_targets = |raw: &str, field: &str| -> Result<Vec<PolicyTarget>, String> {
        let trimmed = raw.trim();
        let list: Vec<PolicyTarget> = if trimmed.is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(trimmed).map_err(|e| format!("{field}: {e}"))?
        };
        for target in &list {
            if !matches!(target.provider.as_str(), "jellyfin" | "emby" | "plex")
                || target.server_id.trim().is_empty()
                || target.id.trim().is_empty()
            {
                return Err(format!(
                    "{field} entries require provider (jellyfin/emby/plex), serverId, and stable id."
                ));
            }
        }
        Ok(list)
    };
    let excluded_users = parse_targets(excluded_users_raw, "excludedUsers")?;
    let excluded_libraries = parse_targets(excluded_libraries_raw, "excludedLibraries")?;
    Ok(json!({
        "minimumWatchSecs": minimum,
        "reconnectWindowSecs": reconnect,
        "excludedUsers": excluded_users,
        "excludedLibraries": excluded_libraries,
    }))
}

#[component]
fn StructuredPolicyEditor(
    policy: Signal<TrackingPolicy>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let draft = RwSignal::new(FormDraft::new(json!({
        "minimumWatchSecs": "0",
        "reconnectWindowSecs": "0",
        "excludedUsers": "[]",
        "excludedLibraries": "[]",
    })));
    let prepared = RwSignal::new(Value::Null);
    let confirm = RwSignal::new(false);
    let confirm_captured = crate::tabs::l10n::guard_modal_server_switch(confirm);
    let busy = RwSignal::new(false);
    let exec_ticket = RwSignal::new(0u64);
    let error_msg = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        confirm.set(false);
        prepared.set(Value::Null);
        error_msg.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm.set(false);
        }
    });
    Effect::new(move |_| {
        let current = policy.get();
        draft.update(|d| {
            d.apply_server_refresh(json!({
                "minimumWatchSecs": current.minimum_watch_secs.to_string(),
                "reconnectWindowSecs": current.reconnect_window_secs.to_string(),
                "excludedUsers": serde_json::to_string_pretty(&current.excluded_users).unwrap_or_else(|_| "[]".into()),
                "excludedLibraries": serde_json::to_string_pretty(&current.excluded_libraries).unwrap_or_else(|_| "[]".into()),
            }));
        });
    });
    let review = move |_| {
        if busy.get_untracked() || !context.can_write_area(crate::state::PeerArea::Settings) {
            return;
        }
        let val = draft.with_untracked(|d| d.value()).unwrap_or_default();
        match validate_policy_payload(
            &text(&val, "minimumWatchSecs"),
            &text(&val, "reconnectWindowSecs"),
            &text(&val, "excludedUsers"),
            &text(&val, "excludedLibraries"),
        ) {
            Ok(body) => {
                prepared.set(body);
                confirm.set(true);
                error_msg.set(None);
            }
            Err(message) => error_msg.set(Some(message)),
        }
    };
    let execute = move |_| {
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area(crate::state::PeerArea::Settings)
            || !prepared.with_untracked(Value::is_object)
        {
            return;
        }
        let server_epoch = context.server_epoch.get_untracked();
        let current_server = context.active_server_id.get_untracked();
        if let Some(captured) = confirm_captured.get_untracked() {
            if captured.server_epoch != server_epoch || captured.server_id != current_server {
                confirm.set(false);
                context.toast(tt(context, "PeerSwitch.staleConfirmBlocked"), true);
                return;
            }
        }
        let body = prepared.get_untracked();
        let session_epoch = context.session_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = exec_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, exec_ticket, ticket);
        spawn_local(async move {
            let response = ApiClient
                .request("/api/v1/admin/streaming/policies", "PUT", Some(&body))
                .await;
            if busy.try_get_untracked().is_none()
                || exec_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match response {
                Ok(_) => {
                    draft.update(|d| {
                        d.mark_saved(json!({
                            "minimumWatchSecs": body["minimumWatchSecs"].to_string(),
                            "reconnectWindowSecs": body["reconnectWindowSecs"].to_string(),
                            "excludedUsers": serde_json::to_string_pretty(&body["excludedUsers"]).unwrap_or_else(|_| "[]".into()),
                            "excludedLibraries": serde_json::to_string_pretty(&body["excludedLibraries"]).unwrap_or_else(|_| "[]".into()),
                        }));
                    });
                    on_changed.run(());
                    context.toast(tt(context, "Tracking policy updated."), false);
                    error_msg.set(None);
                }
                Err(e) => {
                    error_msg.set(Some(e.message.clone()));
                    context.toast(tt(context, &e.message), true);
                }
            }
            busy_guard.release();
            confirm.set(false);
        });
    };
    view! {
        <div class="af-st-form">
            <div class="af-st-form-pair">
                <label class="af-v2-field">
                    <span>{move || tt(context, "Minimum Watch (secs)")}</span>
                    <input
                        type="number"
                        min="0"
                        max="86400"
                        class="af-v2-input tabular-nums"
                        disabled=move || busy.get()
                        prop:value=move || draft.with(|d| d.value().map(|v| text(&v, "minimumWatchSecs")).unwrap_or_default())
                        on:input=move |e| {
                            let val = event_target_value(&e);
                            draft.update(|d| { let _ = d.edit("minimumWatchSecs", json!(val)); });
                        }
                    />
                </label>
                <label class="af-v2-field">
                    <span>{move || tt(context, "Reconnect Window (secs)")}</span>
                    <input
                        type="number"
                        min="0"
                        max="3600"
                        class="af-v2-input tabular-nums"
                        disabled=move || busy.get()
                        prop:value=move || draft.with(|d| d.value().map(|v| text(&v, "reconnectWindowSecs")).unwrap_or_default())
                        on:input=move |e| {
                            let val = event_target_value(&e);
                            draft.update(|d| { let _ = d.edit("reconnectWindowSecs", json!(val)); });
                        }
                    />
                </label>
            </div>
            <div class="af-st-form-pair">
                <label class="af-v2-field">
                    <span>{move || tt(context, "Excluded Users JSON")}</span>
                    <textarea
                        rows="8"
                        class="af-v2-input af-v2-input--mono af-st-json-textarea"
                        disabled=move || busy.get()
                        prop:value=move || draft.with(|d| d.value().map(|v| text(&v, "excludedUsers")).unwrap_or_default())
                        on:input=move |e| {
                            let val = event_target_value(&e);
                            draft.update(|d| { let _ = d.edit("excludedUsers", json!(val)); });
                        }
                    ></textarea>
                </label>
                <label class="af-v2-field">
                    <span>{move || tt(context, "Excluded Libraries JSON")}</span>
                    <textarea
                        rows="8"
                        class="af-v2-input af-v2-input--mono af-st-json-textarea"
                        disabled=move || busy.get()
                        prop:value=move || draft.with(|d| d.value().map(|v| text(&v, "excludedLibraries")).unwrap_or_default())
                        on:input=move |e| {
                            let val = event_target_value(&e);
                            draft.update(|d| { let _ = d.edit("excludedLibraries", json!(val)); });
                        }
                    ></textarea>
                </label>
            </div>
            <p class="af-v2-hint af-st-policy-hint">
                {move || tt(
                    context,
                    "Policy targets require provider, serverId, stable user/library id and name. Refreshes preserve unsaved edits.",
                )}
            </p>
            {move || {
                error_msg.get().map(|msg| view! {
                    <div role="alert" class="af-v2-callout" data-tone="bad">
                        <div class="af-v2-callout-title">
                            <Icon name=IconName::CircleAlert />
                            <span>{msg}</span>
                        </div>
                    </div>
                })
            }}
            <div class="af-st-form-foot">
                <button
                    type="button"
                    class="af-v2-btn-primary"
                    disabled=move || {
                        busy.get() || !context.can_write_area(crate::state::PeerArea::Settings)
                    }
                    title=move || {
                        context
                            .area_block_reason(crate::state::PeerArea::Settings, true)
                            .unwrap_or_default()
                    }
                    on:click=review
                >
                    {move || tt(context, "Save Tracking Policy")}
                </button>
            </div>
            <Modal
                open=confirm
                title=Signal::derive(move || {
                    let server = confirm_captured
                        .get()
                        .and_then(|c| c.server_name)
                        .or_else(|| context.active_server_name());
                    crate::tabs::l10n::confirm_dialog_title(
                        context,
                        "Review exact administrative request",
                        server.as_deref(),
                    )
                })
            >
                <div class="af-st-form">
                    <p class="af-st-review-endpoint">{"PUT /api/v1/admin/streaming/policies"}</p>
                    <pre class="af-v2-code af-code af-st-code-preview">
                        {move || serde_json::to_string_pretty(&prepared.get()).unwrap_or_default()}
                    </pre>
                    <div class="af-st-form-foot">
                        // r7 R4.8 [S8, F10]: a ghost Cancel left of the primary, as
                        // in the server settings modal; it closes without applying.
                        <button
                            type="button"
                            class="af-v2-btn"
                            data-variant="ghost"
                            disabled=move || busy.get()
                            on:click=move |_| confirm.set(false)
                        >
                            {move || tt(context, "Common.cancel")}
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn-primary"
                            disabled=move || busy.get()
                            on:click=execute
                        >
                            {move || tt(context, "Apply reviewed change")}
                        </button>
                    </div>
                </div>
            </Modal>
        </div>
    }
}

fn validate_user_binding_input(
    af_user_id_raw: &str,
    provider: &str,
    server_id: &str,
    provider_user_id: &str,
) -> Result<Value, String> {
    let af_user_id: i64 = af_user_id_raw
        .trim()
        .parse()
        .map_err(|_| "afUserId must be a positive integer.".to_string())?;
    if af_user_id <= 0 {
        return Err("afUserId must be a positive integer.".into());
    }
    let clean_provider = provider.trim().to_ascii_lowercase();
    if !matches!(clean_provider.as_str(), "jellyfin" | "emby" | "plex") {
        return Err("provider must be jellyfin, emby, or plex.".into());
    }
    let clean_server = server_id.trim();
    let clean_remote = provider_user_id.trim();
    if clean_server.is_empty() || clean_remote.is_empty() {
        return Err("serverId and providerUserId are required.".into());
    }
    Ok(json!({
        "afUserId": af_user_id,
        "provider": clean_provider,
        "serverId": clean_server,
        "providerUserId": clean_remote,
    }))
}

#[component]
fn StructuredUserBindingsEditor(
    links: Signal<UserBindings>,
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let af_user_id = RwSignal::new(String::new());
    let provider = RwSignal::new("jellyfin".to_string());
    let server_id = RwSignal::new(String::new());
    let provider_user_id = RwSignal::new(String::new());
    let pending_request = RwSignal::new(None::<(&'static str, Value)>);
    let confirm = RwSignal::new(false);
    let confirm_captured = crate::tabs::l10n::guard_modal_server_switch(confirm);
    let busy = RwSignal::new(false);
    let exec_ticket = RwSignal::new(0u64);
    let error_msg = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Users);
        exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        confirm.set(false);
        pending_request.set(None);
        error_msg.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Users) {
            exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm.set(false);
        }
    });
    let review_upsert = move |_| {
        if busy.get_untracked() || !context.can_write_area(crate::state::PeerArea::Users) {
            return;
        }
        match validate_user_binding_input(
            &af_user_id.get_untracked(),
            &provider.get_untracked(),
            &server_id.get_untracked(),
            &provider_user_id.get_untracked(),
        ) {
            Ok(body) => {
                pending_request.set(Some(("PUT", body)));
                confirm.set(true);
                error_msg.set(None);
            }
            Err(message) => error_msg.set(Some(message)),
        }
    };
    let execute = move |_| {
        let Some((method, body)) = pending_request.get_untracked() else {
            return;
        };
        if busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area(crate::state::PeerArea::Users)
        {
            return;
        }
        let server_epoch = context.server_epoch.get_untracked();
        let current_server = context.active_server_id.get_untracked();
        if let Some(captured) = confirm_captured.get_untracked() {
            if captured.server_epoch != server_epoch || captured.server_id != current_server {
                confirm.set(false);
                context.toast(tt(context, "PeerSwitch.staleConfirmBlocked"), true);
                return;
            }
        }
        let session_epoch = context.session_epoch.get_untracked();
        let users_grant = context.area_revocation_epoch_untracked(PeerArea::Users);
        exec_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = exec_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, exec_ticket, ticket);
        spawn_local(async move {
            let response = ApiClient
                .request("/api/v1/admin/streaming/user-links", method, Some(&body))
                .await;
            if busy.try_get_untracked().is_none()
                || exec_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Users) != users_grant
                || !context.can_write_area_untracked(PeerArea::Users)
            {
                return;
            }
            match response {
                Ok(_) => {
                    if method == "PUT" {
                        provider_user_id.set(String::new());
                    }
                    on_changed.run(());
                    context.toast(
                        tt(
                            context,
                            if method == "DELETE" {
                                "User identity link removed."
                            } else {
                                "Explicit user identity link saved."
                            },
                        ),
                        false,
                    );
                    error_msg.set(None);
                }
                Err(e) => {
                    error_msg.set(Some(e.message.clone()));
                    context.toast(tt(context, &e.message), true);
                }
            }
            busy_guard.release();
            confirm.set(false);
            pending_request.set(None);
        });
    };
    view! {
        <div class="af-st-form">
            <div class="af-st-bindings-grid">
                <label class="af-v2-field">
                    <span>{move || tt(context, "AF User ID")}</span>
                    <input
                        type="number"
                        min="1"
                        class="af-v2-input tabular-nums"
                        disabled=move || busy.get()
                        prop:value=move || af_user_id.get()
                        on:input=move |e| af_user_id.set(event_target_value(&e))
                    />
                </label>
                <label class="af-v2-field">
                    <span>{move || tt(context, "Provider")}</span>
                    <select
                        class="af-v2-input af-v2-select"
                        disabled=move || busy.get()
                        prop:value=move || provider.get()
                        on:change=move |e| provider.set(event_target_value(&e))
                    >
                        // r5 R4.8: the visible text is the provider's display label, as the
                        // grid and drawer show it; the values stay the API's provider ids.
                        <option value="jellyfin">{fmt_label("jellyfin")}</option>
                        <option value="emby">{fmt_label("emby")}</option>
                        <option value="plex">{fmt_label("plex")}</option>
                    </select>
                </label>
                <label class="af-v2-field">
                    <span>{move || tt(context, "Server ID")}</span>
                    <input
                        type="text"
                        list="streaming-user-link-servers"
                        class="af-v2-input"
                        disabled=move || busy.get()
                        prop:value=move || server_id.get()
                        on:input=move |e| server_id.set(event_target_value(&e))
                    />
                    <datalist id="streaming-user-link-servers">
                        {move || {
                            servers
                                .get()
                                .into_iter()
                                .filter(|s| !s.server_id.is_empty())
                                .map(|s| view! { <option value=s.server_id /> })
                                .collect_view()
                        }}
                    </datalist>
                </label>
                <label class="af-v2-field">
                    <span>{move || tt(context, "Provider User ID")}</span>
                    <input
                        type="text"
                        class="af-v2-input"
                        disabled=move || busy.get()
                        prop:value=move || provider_user_id.get()
                        on:input=move |e| provider_user_id.set(event_target_value(&e))
                    />
                </label>
            </div>
            {move || {
                error_msg.get().map(|msg| view! {
                    <div role="alert" class="af-v2-callout" data-tone="bad">
                        <div class="af-v2-callout-title">
                            <Icon name=IconName::CircleAlert />
                            <span>{msg}</span>
                        </div>
                    </div>
                })
            }}
            <div class="af-st-form-foot">
                <button
                    type="button"
                    class="af-v2-btn"
                    disabled=move || {
                        busy.get() || !context.can_write_area(crate::state::PeerArea::Users)
                    }
                    title=move || {
                        context
                            .area_block_reason(crate::state::PeerArea::Users, true)
                            .unwrap_or_default()
                    }
                    on:click=review_upsert
                >
                    {move || tt(context, "Save Link")}
                </button>
            </div>
            <div class="af-st-table-wrap">
                <table class="af-v2-table">
                    <thead>
                        <tr>
                            <th>{move || tt(context, "AF User ID")}</th>
                            <th class="af-st-binding-provider">{move || tt(context, "Provider")}</th>
                            <th class="af-st-binding-server">{move || tt(context, "Server ID")}</th>
                            <th class="af-st-binding-remote-col">{move || tt(context, "Provider User ID")}</th>
                            <th class="af-v2-table-num">{move || tt(context, "Actions")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        {move || {
                            let rows = links.with(|b| b.links.clone());
                            if rows.is_empty() {
                                vec![view! {
                                    <tr>
                                        <td colspan="5" class="af-st-table-empty">
                                            {move || tt(context, "No explicit user identity links configured.")}
                                        </td>
                                    </tr>
                                }
                                .into_any()]
                            } else {
                                rows.into_iter()
                                    .map(|lnk: UserBinding| {
                                        let payload = json!({
                                            "afUserId": lnk.af_user_id,
                                            "provider": lnk.provider.clone(),
                                            "serverId": lnk.server_id.clone(),
                                            "providerUserId": lnk.provider_user_id.clone(),
                                        });
                                        let user_display = lnk
                                            .af_username
                                            .as_deref()
                                            .filter(|s| !s.is_empty())
                                            .map(|name| format!("#{} ({name})", lnk.af_user_id))
                                            .unwrap_or_else(|| format!("#{}", lnk.af_user_id));
                                        let remove_label = tt_with(
                                            context,
                                            "Delete binding for {user}",
                                            &[("user", &user_display)],
                                        );
                                        let provider_label = fmt_label(&lnk.provider);
                                        let binding_meta = format!("{provider_label} · {}", lnk.server_id);
                                        let remote_title = lnk.provider_user_id.clone();
                                        view! {
                                            <tr>
                                                // r4 B4.8: names and server ids read as text
                                                // (13px sans); only the opaque provider user id is mono.
                                                // r7 R4.3 [P4, S4, F13]: at <=640px the Provider, Server ID
                                                // and Provider user ID columns are hidden, and this cell
                                                // stacks the binding: the user, then "Provider · Server ID"
                                                // as faint meta, then the labelled id on one line, which
                                                // ends in an ellipsis when long (the full id is its
                                                // `title` and its text). Desktop hides both extra lines.
                                                <td class="af-st-binding-user">
                                                    <span class="af-st-binding-name">{user_display}</span>
                                                    <span class="af-st-binding-meta">{binding_meta}</span>
                                                    <span class="af-st-binding-remote">
                                                        <span class="af-st-binding-remote-label">
                                                            {move || tt(context, "Provider User ID")}
                                                        </span>
                                                        <span class="af-st-mono af-st-binding-remote-id" title=remote_title>
                                                            {lnk.provider_user_id.clone()}
                                                        </span>
                                                    </span>
                                                </td>
                                                // r5 R4.8: the provider shows as its display label.
                                                <td class="af-st-binding-provider">{provider_label}</td>
                                                <td class="af-st-binding-server">{lnk.server_id}</td>
                                                <td class="af-st-mono af-st-binding-remote-col">{lnk.provider_user_id}</td>
                                                <td class="af-v2-table-num">
                                                    <button
                                                        type="button"
                                                        class="af-v2-btn af-v2-btn--sm af-st-binding-delete"
                                                        data-variant="ghost"
                                                        aria-label=remove_label
                                                        disabled=move || {
                                                            busy.get()
                                                                || !context.can_write_area(
                                                                    crate::state::PeerArea::Users,
                                                                )
                                                        }
                                                        title=move || {
                                                            context
                                                                .area_block_reason(
                                                                    crate::state::PeerArea::Users,
                                                                    true,
                                                                )
                                                                .unwrap_or_default()
                                                        }
                                                        on:click=move |_| {
                                                            pending_request.set(Some(("DELETE", payload.clone())));
                                                            confirm.set(true);
                                                        }
                                                    >
                                                        {move || tt(context, "Delete")}
                                                    </button>
                                                </td>
                                            </tr>
                                        }
                                        .into_any()
                                    })
                                    .collect::<Vec<_>>()
                            }
                        }}
                    </tbody>
                </table>
            </div>
            <Modal
                open=confirm
                title=Signal::derive(move || {
                    let server = confirm_captured
                        .get()
                        .and_then(|c| c.server_name)
                        .or_else(|| context.active_server_name());
                    crate::tabs::l10n::confirm_dialog_title(
                        context,
                        "Review exact administrative request",
                        server.as_deref(),
                    )
                })
            >
                <div class="af-st-form">
                    <p class="af-st-review-endpoint">
                        {move || {
                            pending_request
                                .get()
                                .map(|(method, _)| format!("{method} /api/v1/admin/streaming/user-links"))
                                .unwrap_or_default()
                        }}
                    </p>
                    <pre class="af-v2-code af-code af-st-code-preview">
                        {move || {
                            pending_request
                                .get()
                                .and_then(|(_, body)| serde_json::to_string_pretty(&body).ok())
                                .unwrap_or_default()
                        }}
                    </pre>
                    <div class="af-st-form-foot">
                        // r7 R4.8 [S8, F10]: a ghost Cancel left of the primary, as
                        // in the server settings modal; it closes without applying.
                        <button
                            type="button"
                            class="af-v2-btn"
                            data-variant="ghost"
                            disabled=move || busy.get()
                            on:click=move |_| confirm.set(false)
                        >
                            {move || tt(context, "Common.cancel")}
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn-primary"
                            disabled=move || busy.get()
                            on:click=execute
                        >
                            {move || tt(context, "Apply reviewed change")}
                        </button>
                    </div>
                </div>
            </Modal>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_and_user_binding_validation_enforce_strict_identities_and_bounds() {
        assert!(validate_policy_payload("30", "120", "[]", "[]").is_ok());
        assert!(validate_policy_payload("-1", "0", "[]", "[]").is_err());
        assert!(validate_policy_payload("0", "5000", "[]", "[]").is_err());
        assert!(validate_policy_payload(
            "0",
            "0",
            r#"[{"provider":"jellyfin","serverId":"","id":"u1"}]"#,
            "[]",
        )
        .is_err());

        assert!(validate_policy_payload(
            "0",
            "0",
            r#"[{"provider":"plex","serverId":"srv-plex","id":"u1"}]"#,
            r#"[{"provider":"emby","serverId":"srv-emby","id":"lib-1"}]"#,
        )
        .is_ok());

        assert!(validate_user_binding_input("2", "jellyfin", "srv-1", "jf-user-1").is_ok());
        assert!(validate_user_binding_input("2", "emby", "srv-1", "emby-user-1").is_ok());
        assert!(validate_user_binding_input("2", "plex", "srv-1", "u1").is_ok());
        assert!(validate_user_binding_input("0", "jellyfin", "srv-1", "jf-user-1").is_err());
        assert!(validate_user_binding_input("2", "demo", "srv-1", "u1").is_err());
        assert!(validate_user_binding_input("2", "emby", "", "u1").is_err());
    }

    #[test]
    fn admin_subnav_toggle_tracks_user_actions_and_topmost_bulk_open() {
        // Bulk programmatic open keeps the topmost section active instead of the last one.
        let mut active = None;
        for section in [
            AdminSection::Policy,
            AdminSection::Bindings,
            AdminSection::Imports,
            AdminSection::Portability,
            AdminSection::Reconciliation,
        ] {
            active = next_active_section_on_toggle(active, section, true, false);
        }
        assert_eq!(active, Some(AdminSection::Policy));

        // Reverse programmatic open also resolves to the topmost open section.
        let mut reverse = None;
        for section in [AdminSection::Reconciliation, AdminSection::Bindings] {
            reverse = next_active_section_on_toggle(reverse, section, true, false);
        }
        assert_eq!(reverse, Some(AdminSection::Bindings));

        // Explicit user summary toggle activates the chosen section.
        let active = next_active_section_on_toggle(active, AdminSection::Imports, true, true);
        assert_eq!(active, Some(AdminSection::Imports));

        // Closing an inactive section keeps the current active section.
        let active = next_active_section_on_toggle(active, AdminSection::Policy, false, true);
        assert_eq!(active, Some(AdminSection::Imports));

        // Closing the active section clears it back to None.
        let active = next_active_section_on_toggle(active, AdminSection::Imports, false, true);
        assert_eq!(active, None);
    }

    #[test]
    fn admin_subnav_visibility_selects_topmost_open_section_in_view() {
        for section in AdminSection::ALL {
            assert_eq!(AdminSection::from_key(section.key()), Some(section));
        }
        assert_eq!(AdminSection::from_key("unknown"), None);

        // No open sections -> None even if closed panels intersect the viewport.
        assert_eq!(
            resolve_active_section_from_visibility(None, &[false; 5], &[true; 5], false),
            None
        );

        // All sections open at top of page -> Policy.
        let all_open = [true; 5];
        assert_eq!(
            resolve_active_section_from_visibility(
                Some(AdminSection::Policy),
                &all_open,
                &[true, true, false, false, false],
                false
            ),
            Some(AdminSection::Policy)
        );

        // Scrolled past Policy into Bindings and Imports -> topmost visible open is Bindings.
        assert_eq!(
            resolve_active_section_from_visibility(
                Some(AdminSection::Policy),
                &all_open,
                &[false, true, true, false, false],
                false
            ),
            Some(AdminSection::Bindings)
        );

        // Closed sections above an open visible section are ignored.
        assert_eq!(
            resolve_active_section_from_visibility(
                None,
                &[false, false, true, false, false],
                &[true, true, true, false, false],
                false
            ),
            Some(AdminSection::Imports)
        );

        // When no open section intersects, preserve current if still open, else topmost open.
        assert_eq!(
            resolve_active_section_from_visibility(
                Some(AdminSection::Imports),
                &[false, true, true, false, false],
                &[false; 5],
                false
            ),
            Some(AdminSection::Imports)
        );
        assert_eq!(
            resolve_active_section_from_visibility(
                Some(AdminSection::Policy),
                &[false, true, true, false, false],
                &[false; 5],
                false
            ),
            Some(AdminSection::Bindings)
        );
    }

    #[test]
    fn admin_subnav_end_of_scroller_selects_last_open_section_in_view() {
        let all_open = [true; 5];
        let tail = [false, false, true, true, true];
        // Mid-page: the topmost open section in view wins.
        assert_eq!(
            resolve_active_section_from_visibility(None, &all_open, &tail, false),
            Some(AdminSection::Imports)
        );
        // At the end of the scroller the last sections can never reach the band, so the
        // lowest open intersecting section wins (r4 FC2).
        assert_eq!(
            resolve_active_section_from_visibility(None, &all_open, &tail, true),
            Some(AdminSection::Reconciliation)
        );
        // Closed sections are still skipped at the end.
        assert_eq!(
            resolve_active_section_from_visibility(
                None,
                &[true, true, true, true, false],
                &tail,
                true
            ),
            Some(AdminSection::Portability)
        );
    }

    #[test]
    fn admin_subnav_click_pins_section_until_the_user_scrolls_or_it_closes() {
        let all_open = [true; 5];
        // Clicking "Reconciliation" near the page bottom: earlier sections stay in view and
        // the scroller is not (yet) at its end. The pin keeps Reconciliation current.
        let in_view = [false, false, true, true, true];
        assert_eq!(
            resolve_active_section_with_pin(
                Some(AdminSection::Reconciliation),
                Some(AdminSection::Reconciliation),
                &all_open,
                &in_view,
                false,
            ),
            (
                Some(AdminSection::Reconciliation),
                Some(AdminSection::Reconciliation)
            )
        );
        // Clicking "Archive and restore" with Reconciliation open below it: at the end of the
        // scroller the natural pick is Reconciliation, but the pin keeps Portability.
        assert_eq!(
            resolve_active_section_with_pin(
                Some(AdminSection::Portability),
                Some(AdminSection::Portability),
                &all_open,
                &in_view,
                true,
            ),
            (
                Some(AdminSection::Portability),
                Some(AdminSection::Portability)
            )
        );
        // r5 R4.1 (INT1): after "Import events" is clicked from the scroller's end, a
        // recompute against stale end-of-page data used to see the scroll position "agree"
        // and release the pin. Agreement no longer releases it, so no stale snapshot can hand
        // the highlight to "User bindings" afterwards.
        assert_eq!(
            resolve_active_section_with_pin(
                Some(AdminSection::Imports),
                Some(AdminSection::Imports),
                &all_open,
                &[false, false, true, true, false],
                false,
            ),
            (Some(AdminSection::Imports), Some(AdminSection::Imports))
        );
        assert_eq!(
            resolve_active_section_with_pin(
                Some(AdminSection::Imports),
                Some(AdminSection::Imports),
                &all_open,
                &[false, true, true, false, false],
                false,
            ),
            (Some(AdminSection::Imports), Some(AdminSection::Imports))
        );
        // A closed pinned section no longer holds the highlight.
        assert_eq!(
            resolve_active_section_with_pin(
                Some(AdminSection::Bindings),
                Some(AdminSection::Bindings),
                &[true, false, true, false, false],
                &[true, false, true, false, false],
                false,
            ),
            (Some(AdminSection::Policy), None)
        );
        // Without a pin the scroll position decides.
        assert_eq!(
            resolve_active_section_with_pin(
                Some(AdminSection::Reconciliation),
                None,
                &all_open,
                &in_view,
                false,
            ),
            (Some(AdminSection::Imports), None)
        );
    }

    #[test]
    fn admin_subnav_pin_survives_its_own_scroll_and_drops_on_the_next_one() {
        let pin = Some(AdminSection::Portability);
        // Scroll events of the click's own programmatic jump keep the pin.
        assert_eq!(pin_after_scroll_event(pin, true), pin);
        // The first scroll event after the jump settled drops it, whatever caused it (a
        // scrollbar drag or track click fires no wheel, touch or key event).
        assert_eq!(pin_after_scroll_event(pin, false), None);
        assert_eq!(pin_after_scroll_event(None, false), None);
        assert_eq!(pin_after_scroll_event(None, true), None);

        // Without `scrollend`, the jump settles after 150ms without scroll events.
        assert_eq!(section_settle_wait_ms(0.0), Some(150));
        assert_eq!(section_settle_wait_ms(40.4), Some(110));
        assert_eq!(section_settle_wait_ms(149.5), None);
        assert_eq!(section_settle_wait_ms(150.0), None);
        assert_eq!(section_settle_wait_ms(900.0), None);
        // A clock step backwards is treated as "just scrolled".
        assert_eq!(section_settle_wait_ms(-5.0), Some(150));

        // r6 R4.4: the settling's end is chosen after the jump ran. A jump that did not move
        // the scroller sends no scroll event, so it is settled at once; otherwise `scrollend`
        // ends it where the browser has it, and the idle rule (from the next frame) elsewhere.
        assert_eq!(
            section_settle_plan(812.0, 812.0, true),
            SectionSettlePlan::Done
        );
        assert_eq!(
            section_settle_plan(812.0, 812.3, false),
            SectionSettlePlan::Done
        );
        assert_eq!(
            section_settle_plan(0.0, 1460.0, true),
            SectionSettlePlan::ScrollEnd
        );
        assert_eq!(
            section_settle_plan(1460.0, 640.0, true),
            SectionSettlePlan::ScrollEnd
        );
        assert_eq!(
            section_settle_plan(0.0, 1460.0, false),
            SectionSettlePlan::Idle
        );
        const { assert!(SECTION_SETTLE_SAFETY_MS > SECTION_SETTLE_IDLE_MS as i32) };

        // Once settled, the released pin hands the highlight back to the scroll position.
        let all_open = [true; 5];
        let after_drag = [false, true, true, false, false];
        let released = pin_after_scroll_event(pin, false);
        assert_eq!(
            resolve_active_section_with_pin(pin, released, &all_open, &after_drag, false),
            (Some(AdminSection::Bindings), None)
        );
    }

    #[test]
    fn admin_subnav_observer_band_follows_the_computed_sticky_offset() {
        // r5 R4.1: the band starts where `scroll_into_view` lands a section, i.e. the
        // scroller's scroll-padding-top (5.5rem, or 4.5rem at <=767px) plus the section's
        // scroll-margin-top (16px, or 12px), not the margin alone (INT1: 104 vs 192).
        assert_eq!(section_landing_offset(88.0, 16.0), 104.0);
        assert_eq!(section_landing_offset(72.0, 12.0), 84.0);
        assert_eq!(
            section_observer_root_margin(section_landing_offset(88.0, 16.0)),
            "-104px 0px 0px 0px"
        );
        assert_eq!(parse_css_px("104px", 0.0), 104.0);
        // Phone value calc(4.5rem + 12px) at a 16px root, and a 20px root font.
        assert_eq!(parse_css_px("84px", 104.0), 84.0);
        assert_eq!(parse_css_px(" 126px ", 104.0), 126.0);
        assert_eq!(parse_css_px("auto", 104.0), 104.0);
        assert_eq!(parse_css_px("", 104.0), 104.0);
        // r6 R4.11: the section margin is -16px above 767px, so a section lands at 72px,
        // 16px below the 56px app bar, level with the stuck sub-nav.
        assert_eq!(parse_css_px("-16px", 104.0), -16.0);
        assert_eq!(section_landing_offset(88.0, -16.0), 72.0);
        assert_eq!(section_landing_offset(4.0, -16.0), 0.0);
        assert_eq!(
            section_observer_root_margin(section_landing_offset(88.0, -16.0)),
            "-72px 0px 0px 0px"
        );
        assert_eq!(section_observer_root_margin(104.0), "-104px 0px 0px 0px");
        assert_eq!(section_observer_root_margin(83.6), "-84px 0px 0px 0px");
        for key in [
            "PageDown",
            "PageUp",
            "ArrowDown",
            "ArrowUp",
            "Home",
            "End",
            " ",
        ] {
            assert!(is_scroll_key(key), "{key} scrolls");
        }
        for key in ["Enter", "Tab", "a", "Escape"] {
            assert!(!is_scroll_key(key), "{key} does not scroll");
        }
    }
}
