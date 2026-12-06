use af_web_core::{
    i18n::{translate, translate_with},
    ws::ConnectionState,
};
use leptos::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::JsCast;

/// The application provides its live locale once for reusable UI controls.
#[derive(Clone, Copy)]
pub struct UiLocale(pub Signal<String>);

pub(crate) fn ui_locale() -> Signal<String> {
    use_context::<UiLocale>()
        .map(|locale| locale.0)
        .unwrap_or_else(|| "en".to_string().into())
}

pub fn ui_t(key: &str) -> String {
    translate(&ui_locale().get(), key)
}

pub fn ui_t_with(key: &str, params: &[(&str, &str)]) -> String {
    translate_with(&ui_locale().get(), key, params)
}

fn search_accessible_label(placeholder: &str) -> String {
    if placeholder.is_empty() {
        ui_t("Shell.search")
    } else {
        ui_t(placeholder)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Success,
    Warning,
    Danger,
    Indigo,
    Violet,
    Muted,
}

impl From<&str> for BadgeTone {
    fn from(tone: &str) -> Self {
        match tone.trim().to_ascii_lowercase().as_str() {
            "amber" | "warning" => Self::Warning,
            "emerald" | "green" | "success" => Self::Success,
            "rose" | "red" | "danger" => Self::Danger,
            "indigo" | "cyan" | "info" => Self::Indigo,
            "violet" | "purple" => Self::Violet,
            "muted" | "slate" => Self::Muted,
            _ => Self::Neutral,
        }
    }
}

/// One colour map for every status in the product.
///
/// Green means working, amber means a person is needed, rose means broken. Those
/// three render as a dot and a word. Everything else is a plain fact and renders
/// as a muted word with no dot; indigo is reserved for selection ("you are
/// here"), so it is a tag as well, never a status.
fn badge_class(tone: &str) -> &'static str {
    match BadgeTone::from(tone) {
        BadgeTone::Success => "af-status af-status-ok",
        BadgeTone::Warning => "af-status af-status-warn",
        BadgeTone::Danger => "af-status af-status-bad",
        BadgeTone::Indigo => "af-tag af-tag-accent",
        BadgeTone::Neutral | BadgeTone::Violet | BadgeTone::Muted => "af-tag",
    }
}

fn connection_label(state: ConnectionState, locale: &str) -> String {
    let key = match state {
        ConnectionState::Connected => "Connection.connected",
        ConnectionState::Fallback => "Connection.polling",
        ConnectionState::Reconnecting => "Connection.reconnecting",
        ConnectionState::Offline => "Connection.offline",
        ConnectionState::Connecting => "Connection.connecting",
    };
    translate(locale, key)
}

/// The DOM id of a tab (`kind` "tab") or its panel ("tabpanel"), shared by
/// [`TabsBar`], [`TabPanel`] and pages that draw their own tablist around a
/// `TabPanel`. An empty `prefix` means "af".
pub fn tab_dom_id(prefix: &str, kind: &str, id: &str) -> String {
    let prefix = if prefix.is_empty() { "af" } else { prefix };
    let safe_id: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    format!("{prefix}-{kind}-{safe_id}")
}

fn section_class() -> &'static str {
    "af-section min-w-0 max-w-full"
}

fn button_appearance(primary: bool, tone: &str) -> (&'static str, Option<&'static str>) {
    let normalized = tone.trim().to_ascii_lowercase();
    if primary || normalized == "primary" {
        ("af-btn-primary", None)
    } else {
        let data_tone = match normalized.as_str() {
            "danger" => Some("danger"),
            "success" => Some("success"),
            _ => None,
        };
        ("af-btn", data_tone)
    }
}

fn modal_dialog_class() -> &'static str {
    "af-modal min-w-0 max-w-full"
}

fn modal_close_button_class() -> &'static str {
    "af-btn af-flush-end min-w-10 shrink-0"
}

fn confirm_button_appearance(danger: bool) -> (&'static str, Option<&'static str>) {
    if danger {
        ("af-btn", Some("danger"))
    } else {
        ("af-btn-primary", None)
    }
}

fn normalize_heading_level(level: u8) -> u8 {
    match level {
        2..=6 => level,
        _ => 2,
    }
}

/// A titled run of content on the canvas. It draws no box: the hairline under
/// the title is its only chrome. Pass `heading_level` (2..=6, default 2) when
/// nesting sections inside a sub-pane that already has a higher-level heading.
#[component]
pub fn Section(
    #[prop(optional, into)] title: Signal<String>,
    #[prop(default = 2)] heading_level: u8,
    children: Children,
) -> impl IntoView {
    let level = normalize_heading_level(heading_level);
    view! {
        <section class=section_class()>
            <Show when=move || !title.get().is_empty()>
                {match level {
                    3 => view! { <h3 class="af-section-title">{move || ui_t(&title.get())}</h3> }
                        .into_any(),
                    4 => view! { <h4 class="af-section-title">{move || ui_t(&title.get())}</h4> }
                        .into_any(),
                    5 => view! { <h5 class="af-section-title">{move || ui_t(&title.get())}</h5> }
                        .into_any(),
                    6 => view! { <h6 class="af-section-title">{move || ui_t(&title.get())}</h6> }
                        .into_any(),
                    _ => view! { <h2 class="af-section-title">{move || ui_t(&title.get())}</h2> }
                        .into_any(),
                }}
            </Show>
            {children()}
        </section>
    }
}

static NEXT_MENU_ID: AtomicUsize = AtomicUsize::new(0);

fn menu_label(explicit: &str) -> String {
    if explicit.is_empty() {
        ui_t("Common.moreActions")
    } else {
        ui_t(explicit)
    }
}

fn hide_popover(element: &web_sys::HtmlElement) {
    if let Ok(hide) = js_sys::Reflect::get(element, &"hidePopover".into()) {
        if let Some(hide) = hide.dyn_ref::<js_sys::Function>() {
            let _ = hide.call0(element);
        }
    }
}

fn chose_menu_item(event: &web_sys::MouseEvent) -> bool {
    event
        .target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        .and_then(|element| element.closest("button, a").ok().flatten())
        .is_some()
}

/// The overflow menu for a row or tile: one action stays visible beside it and
/// every other action goes in here. It is a native popover, so it is rendered in
/// the top layer (never clipped by a scroller or grid), closes on Escape or an
/// outside click, and needs no inline positioning styles.
///
/// `icon_trigger` (opt-in, default off) draws the trigger as the Lucide ellipsis
/// icon (`svg.af-icon.af-menu-trigger-icon`) instead of the "⋯" text glyph.
#[component]
pub fn ActionMenu(
    #[prop(optional, into)] label: Signal<String>,
    #[prop(optional)] icon_trigger: bool,
    children: Children,
) -> impl IntoView {
    let id = format!("af-menu-{}", NEXT_MENU_ID.fetch_add(1, Ordering::Relaxed));
    let target = id.clone();
    let menu = NodeRef::<leptos::html::Div>::new();
    let trigger = NodeRef::<leptos::html::Button>::new();
    view! {
        <span class="af-menu-anchor">
            <button
                node_ref=trigger
                type="button"
                class="af-btn af-menu-trigger"
                popovertarget=target
                aria-label=move || menu_label(&label.get())
                title=move || menu_label(&label.get())
            >
                {if icon_trigger {
                    view! {
                        <crate::Icon name=crate::IconName::MoreHorizontal class="af-menu-trigger-icon" />
                    }
                        .into_any()
                } else {
                    view! { <span aria-hidden="true">"⋯"</span> }.into_any()
                }}
            </button>
            <div
                node_ref=menu
                id=id
                popover="auto"
                role="group"
                aria-label=move || menu_label(&label.get())
                class="af-popover af-menu"
                // Capture phase: focus returns to the trigger before the chosen
                // item's own handler runs, so a dialog that item opens records the
                // trigger (still on screen) as the place to return focus to, rather
                // than a menu item that is about to be hidden.
                on:click:capture=move |event: web_sys::MouseEvent| {
                    if chose_menu_item(&event) {
                        if let Some(button) = trigger.get_untracked() {
                            let _ = button.focus();
                        }
                    }
                }
                on:click=move |event: web_sys::MouseEvent| {
                    if chose_menu_item(&event) {
                        if let Some(element) = menu.get_untracked() {
                            hide_popover(&element);
                        }
                    }
                }
            >
                {children()}
            </div>
        </span>
    }
}

#[component]
pub fn Button(
    #[prop(optional)] primary: bool,
    #[prop(optional, into)] tone: String,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] on_click: Option<Callback<web_sys::MouseEvent>>,
    children: Children,
) -> impl IntoView {
    let (class, data_tone) = button_appearance(primary, &tone);
    view! {
        <button
            type="button"
            class=class
            data-tone=data_tone
            disabled=move || disabled.get()
            on:click=move |event| {
                if let Some(callback) = on_click {
                    callback.run(event);
                }
            }
        >
            {children()}
        </button>
    }
}

#[component]
pub fn Badge(
    #[prop(into)] label: Signal<String>,
    #[prop(optional, into)] tone: String,
) -> impl IntoView {
    // A raw state such as `running` or `PENDING_APPROVAL` reads as words; text
    // that is already a phrase or a translation passes through unchanged.
    view! {
        <span class=badge_class(&tone)>
            {move || af_web_core::format::humanize_identifier(&ui_t(&label.get()))}
        </span>
    }
}

#[component]
pub fn ConnectionStatus(
    #[prop(into)] state: Signal<ConnectionState>,
    #[prop(optional, into)] locale: Signal<String>,
) -> impl IntoView {
    let shared_locale = ui_locale();
    view! {
        <span class="af-connection" role="status">
            <span
                aria-hidden="true"
                class=move || match state.get() {
                    ConnectionState::Connected => "obs-beacon-live",
                    ConnectionState::Offline => "obs-beacon-offline",
                    _ => "obs-beacon-reconnecting",
                }
            ></span>
            <span class="af-status-label">
                {move || {
                    let current = shared_locale.get();
                    let explicit = locale.get();
                    connection_label(state.get(), if explicit.is_empty() { &current } else { &explicit })
                }}
            </span>
        </span>
    }
}

#[component]
pub fn MarkdownView(
    #[prop(into)] source: Signal<String>,
    #[prop(optional, into)] class: String,
) -> impl IntoView {
    let html = RwSignal::new(af_web_core::markdown::render_markdown(
        &source.get_untracked(),
    ));
    let generation = RwSignal::new(0u64);
    Effect::new(move |_| {
        let text = source.get();
        generation.update(|g| *g += 1);
        let ticket = generation.get_untracked();
        html.set(af_web_core::markdown::render_markdown(&text));
        wasm_bindgen_futures::spawn_local(async move {
            let rendered = af_web_core::markdown::render_markdown_async(text).await;
            if generation.try_get_untracked() == Some(ticket) {
                html.set(rendered);
            }
        });
    });
    view! {
        <div
            class=format!("af-markdown-preview min-w-0 max-w-full {class}")
            inner_html=move || html.get()
        ></div>
    }
}

fn dialog_focusable_elements(dialog: &web_sys::Element) -> Vec<web_sys::HtmlElement> {
    let Ok(nodes) = dialog.query_selector_all(
        "button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex=\"-1\"])",
    ) else {
        return Vec::new();
    };
    (0..nodes.length())
        .filter_map(|index| nodes.item(index)?.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|element| {
            element.tab_index() >= 0
                && !element.matches(":disabled").unwrap_or(true)
                && element
                    .closest("[hidden], [inert]")
                    .ok()
                    .flatten()
                    .is_none()
                && element.get_bounding_client_rect().width() > 0.0
                && element.get_bounding_client_rect().height() > 0.0
        })
        .collect()
}

#[component]
pub fn Modal(
    open: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    children: Children,
) -> impl IntoView {
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let previous_focus = StoredValue::new_local(None::<web_sys::HtmlElement>);
    let restore_focus = move || {
        if let Some(element) = previous_focus.with_value(|previous| previous.clone()) {
            previous_focus.set_value(None);
            if element.is_connected() {
                let _ = element.focus();
            }
        }
    };
    on_cleanup(move || {
        if let Some(element) = dialog.get_untracked() {
            if element.open() {
                element.close();
            }
        }
        restore_focus();
    });
    Effect::new(move |_| {
        let is_open = open.get();
        if let Some(element) = dialog.get() {
            if is_open {
                if !element.open() {
                    previous_focus.set_value(
                        web_sys::window()
                            .and_then(|window| window.document())
                            .and_then(|document| document.active_element())
                            .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok()),
                    );
                    if element.show_modal().is_ok() {
                        let focusable = dialog_focusable_elements(&element);
                        let target = focusable
                            .iter()
                            .find(|control| {
                                control.get_attribute("data-af-autofocus").as_deref()
                                    == Some("true")
                            })
                            .or_else(|| focusable.first());
                        if let Some(target) = target {
                            let _ = target.focus();
                        } else {
                            let _ = element.focus();
                        }
                    }
                }
            } else {
                if element.open() {
                    element.close();
                }
                restore_focus();
            }
        }
    });
    view! {
        <dialog
            node_ref=dialog
            class=modal_dialog_class()
            role="dialog"
            aria-modal="true"
            aria-label=move || ui_t(&title.get())
            tabindex="-1"
            on:keydown=move |event: web_sys::KeyboardEvent| {
                if !open.get_untracked() {
                    return;
                }
                if event.key() == "Escape" {
                    event.prevent_default();
                    event.stop_propagation();
                    open.set(false);
                    return;
                }
                if event.key() != "Tab" {
                    return;
                }
                let Some(dialog) = dialog.get() else { return; };
                let focusable = dialog_focusable_elements(&dialog);
                let Some(first) = focusable.first() else {
                    if event.cancelable() { event.prevent_default(); }
                    let _ = dialog.focus();
                    return;
                };
                let last = focusable.last().unwrap();
                let active = web_sys::window()
                    .and_then(|window| window.document())
                    .and_then(|document| document.active_element());
                let at_first = active.as_ref() == Some(first.unchecked_ref());
                let at_last = active.as_ref() == Some(last.unchecked_ref());
                let outside = active.as_ref().is_none_or(|active| !dialog.contains(Some(active)));
                let target = if event.shift_key() && (at_first || outside) {
                    Some(last)
                } else if !event.shift_key() && (at_last || outside) {
                    Some(first)
                } else {
                    None
                };
                if let Some(target) = target {
                    if event.cancelable() { event.prevent_default(); }
                    let _ = target.focus();
                }
            }
            on:cancel=move |event: web_sys::Event| {
                if event.cancelable() {
                    event.prevent_default();
                }
                open.set(false);
            }
            on:close=move |_| {
                // Native close events are queued. A dialog may already have
                // reopened when an earlier close event is delivered.
                if dialog.get_untracked().is_some_and(|element| !element.open()) {
                    open.set(false);
                }
            }
        >
            <div class="af-modal-head">
                <h2 class="af-dialog-title min-w-0">{move || ui_t(&title.get())}</h2>
                <button
                    type="button"
                    class=modal_close_button_class()
                    aria-label=move || ui_t("Common.closeDialog")
                    on:click=move |_| open.set(false)
                >
                    "×"
                </button>
            </div>
            {children()}
        </dialog>
    }
}

#[component]
pub fn Drawer(
    open: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    children: Children,
) -> impl IntoView {
    view! {
        <div class="af-drawer">
            <Modal open title>{children()}</Modal>
        </div>
    }
}

#[component]
pub fn ConfirmDialog(
    open: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    #[prop(into)] message: Signal<String>,
    on_confirm: Callback<()>,
    #[prop(into, default = "Common.confirm".into())] confirm_label: Signal<String>,
    #[prop(optional, into)] busy: Signal<bool>,
    #[prop(optional)] danger: bool,
) -> impl IntoView {
    let (confirm_class, confirm_tone) = confirm_button_appearance(danger);
    view! {
        <Modal open title>
            <p class="text-sm text-slate-300 mb-5">{move || ui_t(&message.get())}</p>
            <div class="af-modal-footer af-actions af-actions-end">
                <button
                    type="button"
                    class="af-btn"
                    data-af-autofocus="true"
                    disabled=move || busy.get()
                    on:click=move |_| open.set(false)
                >
                    {move || ui_t("Common.cancel")}
                </button>
                <button
                    type="button"
                    class=confirm_class
                    data-tone=confirm_tone
                    data-confirm="true"
                    disabled=move || busy.get()
                    on:click=move |_| on_confirm.run(())
                >
                    {move || ui_t(&confirm_label.get())}
                </button>
            </div>
        </Modal>
    }
}

/// `(tab_key, count_text, optional_tone)` entry for [`TabsBar`]'s optional `counts` prop.
pub type TabCountEntry = (String, String, Option<&'static str>);

fn normalize_count_tone(tone: Option<&'static str>) -> Option<&'static str> {
    match tone.map(str::trim) {
        Some("warn") => Some("warn"),
        Some("bad") => Some("bad"),
        Some("accent") => Some("accent"),
        _ => None,
    }
}

fn tab_count_for_key(
    counts: &[TabCountEntry],
    key: &str,
) -> Option<(String, Option<&'static str>)> {
    counts.iter().find_map(|(tab_key, text, tone)| {
        if tab_key == key && !text.trim().is_empty() {
            Some((text.clone(), normalize_count_tone(*tone)))
        } else {
            None
        }
    })
}

fn resolve_tab_count(
    counts: Signal<Vec<TabCountEntry>>,
    key: &str,
) -> Option<(String, Option<&'static str>)> {
    counts.with(|entries| tab_count_for_key(entries, key))
}

fn render_tab_button(
    id: String,
    label: String,
    active: RwSignal<String>,
    prefix: StoredValue<String>,
    counts: Option<Signal<Vec<TabCountEntry>>>,
) -> impl IntoView {
    let selected = id.clone();
    let tab_index = id.clone();
    let ctrl_id = id.clone();
    let target = id.clone();
    let count_key = id.clone();
    let tab_id = prefix.with_value(|prefix| tab_dom_id(prefix, "tab", &id));
    let count_view = counts.map(|counts| {
        move || {
            resolve_tab_count(counts, &count_key).map(|(text, tone)| {
                view! {
                    <span class="af-v2-count" aria-hidden="true" data-tone=tone>
                        {text}
                    </span>
                }
            })
        }
    });
    view! {
        <button
            type="button"
            id=tab_id
            aria-controls=move || {
                (active.get() == ctrl_id).then(|| {
                    prefix.with_value(|prefix| tab_dom_id(prefix, "tabpanel", &ctrl_id))
                })
            }
            role="tab"
            class="af-tab"
            class:af-tab-active=move || active.get() == selected
            aria-selected=move || (active.get() == tab_index).to_string()
            tabindex=move || if active.get() == id { 0 } else { -1 }
            on:click=move |_| active.set(target.clone())
        >
            {move || ui_t(&label)}
            {count_view}
        </button>
    }
}

/// Optional count badge shown beside a tab label inside [`TabsBar`].
///
/// The count span carries `aria-hidden="true"` so a tab's accessible name
/// remains its label alone across poll updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabCount {
    pub text: String,
    pub tone: Option<&'static str>,
}

impl TabCount {
    pub fn neutral(count: impl ToString) -> Self {
        Self {
            text: count.to_string(),
            tone: None,
        }
    }

    pub fn warn(count: impl ToString) -> Self {
        Self {
            text: count.to_string(),
            tone: Some("warn"),
        }
    }

    pub fn bad(count: impl ToString) -> Self {
        Self {
            text: count.to_string(),
            tone: Some("bad"),
        }
    }

    pub fn with_tone(count: impl ToString, tone: Option<&'static str>) -> Self {
        Self {
            text: count.to_string(),
            tone,
        }
    }
}

fn tabs_bar_classes(v2: bool) -> (&'static str, &'static str) {
    if v2 {
        ("af-v2-tabs", "af-v2-tab")
    } else {
        ("af-tabs", "af-tab")
    }
}

fn resolve_tablist_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(ui_t(trimmed))
    }
}

fn lookup_tab_count(counts: &[(String, TabCount)], tab_id: &str) -> Option<TabCount> {
    counts
        .iter()
        .find(|(item_id, _)| item_id == tab_id)
        .map(|(_, count)| count.clone())
}

fn tabs_bar_ids(tabs: &[(String, String)]) -> Vec<String> {
    tabs.iter().map(|(id, _)| id.clone()).collect()
}

fn tabs_bar_fallback_active(available: &[String], selected: &str) -> Option<String> {
    if available.iter().any(|id| id == selected) {
        None
    } else {
        available.first().cloned()
    }
}

fn tabs_bar_next_index(len: usize, current: usize, key: &str) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let direction = match key {
        "ArrowRight" => 1,
        "ArrowLeft" => -1,
        "Home" => -10000,
        "End" => 10000,
        _ => return None,
    };
    let index = if direction == -10000 {
        0
    } else if direction == 10000 {
        len - 1
    } else {
        (current as i32 + direction).rem_euclid(len as i32) as usize
    };
    Some(index)
}

fn search_input_classes(v2: bool) -> (&'static str, &'static str, &'static str) {
    if v2 {
        (
            "af-v2-search",
            "af-v2-search-icon",
            "af-input af-v2-search-input",
        )
    } else {
        (
            "af-search-input relative flex items-center min-w-0",
            "pointer-events-none absolute left-3 text-slate-400",
            "af-input obs-search-input pl-9 pr-3 min-w-0 w-full",
        )
    }
}

#[component]
pub fn TabsBar(
    #[prop(into)] tabs: Signal<Vec<(String, String)>>,
    active: RwSignal<String>,
    #[prop(optional, into)] id_prefix: String,
    /// Count chips (`.af-v2-count`). Passing this selects the render path that rebuilds the buttons
    /// when `tabs` changes. It wins over `tab_counts`, which is then ignored.
    #[prop(optional, into)]
    counts: Option<Signal<Vec<TabCountEntry>>>,
    #[prop(optional, into)] aria_label: Signal<String>,
    #[prop(optional)] v2: bool,
    /// Tab badges (`.af-v2-tab-count`). Used only when `counts` is not passed: that render path keys the
    /// buttons by tab id and keeps them mounted across label and count updates.
    #[prop(optional, into)]
    tab_counts: Option<Signal<Vec<(String, TabCount)>>>,
    #[prop(optional)] tablist_ref: Option<NodeRef<leptos::html::Div>>,
    /// Tab icons (opt-in): Lucide path data drawn before the label of the tab with that id, as
    /// `svg.af-icon.af-tab-icon`. Drawn on the keyed render path (when `counts` is not passed).
    #[prop(optional, into)]
    icons: Signal<Vec<(String, &'static [&'static str])>>,
) -> impl IntoView {
    let prefix = StoredValue::new(id_prefix);
    let (list_class, tab_class) = tabs_bar_classes(v2);
    let list_ref = tablist_ref.unwrap_or_default();
    let tab_ids = Memo::new(move |_| tabs.with(|list| tabs_bar_ids(list)));
    Effect::new(move |_| {
        let available = tab_ids.get();
        let selected = active.get();
        if let Some(fallback) = tabs_bar_fallback_active(&available, &selected) {
            active.set(fallback);
        }
    });
    view! {
        <div
            node_ref=list_ref
            role="tablist"
            aria-label=move || resolve_tablist_label(&aria_label.get())
            class=list_class
            on:keydown=move |event| {
                let keys = tab_ids.get_untracked();
                let current = keys.iter().position(|key| *key == active.get_untracked()).unwrap_or(0);
                let Some(index) = tabs_bar_next_index(keys.len(), current, event.key().as_str()) else {
                    return;
                };
                event.prevent_default();
                active.set(keys[index].clone());
                let target = prefix.with_value(|prefix| tab_dom_id(prefix, "tab", &keys[index]));
                if let Some(element) = web_sys::window()
                    .and_then(|window| window.document())
                    .and_then(|document| document.get_element_by_id(&target))
                {
                    use wasm_bindgen::JsCast;
                    if let Some(element) = element.dyn_ref::<web_sys::HtmlElement>() {
                        let _ = element.focus();
                    }
                }
            }
        >
            {match counts {
                Some(counts) => (move || {
                    tabs.get()
                        .into_iter()
                        .map(|(id, label)| {
                            render_tab_button(id, label, active, prefix, Some(counts))
                        })
                        .collect_view()
                })
                .into_any(),
                None => view! {
                    <For
                        each=move || tab_ids.get()
                        key=|id| id.clone()
                        children=move |id| {
                            let selected = id.clone();
                            let tab_index = id.clone();
                            let ctrl_id = id.clone();
                            let target = id.clone();
                            let label_id = id.clone();
                            let count_id = id.clone();
                            let icon_id = id.clone();
                            let dom_id = prefix.with_value(|prefix| tab_dom_id(prefix, "tab", &id));
                            let tab_count = tab_counts.map(|counts| {
                                Memo::new(move |_| {
                                    counts.with(|items| lookup_tab_count(items, &count_id))
                                })
                            });
                            let label_text = move || {
                                tabs.with(|list| {
                                    list.iter()
                                        .find(|(item_id, _)| item_id == &label_id)
                                        .map(|(_, label)| ui_t(label))
                                        .unwrap_or_default()
                                })
                            };
                            view! {
                                <button
                                    type="button"
                                    id=dom_id
                                    aria-controls=move || {
                                        (active.get() == ctrl_id).then(|| {
                                            prefix.with_value(|prefix| tab_dom_id(prefix, "tabpanel", &ctrl_id))
                                        })
                                    }
                                    role="tab"
                                    class=tab_class
                                    class:af-tab-active=move || !v2 && active.get() == selected
                                    aria-selected=move || (active.get() == tab_index).to_string()
                                    tabindex=move || if active.get() == id { 0 } else { -1 }
                                    on:click=move |_| active.set(target.clone())
                                >
                                    {move || {
                                        icons
                                            .with(|list| {
                                                list.iter()
                                                    .find(|(tab_id, _)| *tab_id == icon_id)
                                                    .map(|(_, paths)| *paths)
                                            })
                                            .map(|paths| {
                                                view! {
                                                    <svg
                                                        class="af-icon af-tab-icon"
                                                        viewBox="0 0 24 24"
                                                        fill="none"
                                                        stroke="currentColor"
                                                        stroke-width="1.75"
                                                        stroke-linecap="round"
                                                        stroke-linejoin="round"
                                                        aria-hidden="true"
                                                        focusable="false"
                                                    >
                                                        {paths
                                                            .iter()
                                                            .map(|d| view! { <path d=*d /> })
                                                            .collect_view()}
                                                    </svg>
                                                }
                                            })
                                    }}
                                    {if v2 {
                                        view! { <span>{label_text}</span> }.into_any()
                                    } else {
                                        label_text.into_any()
                                    }}
                                    {tab_count.map(|count_memo| {
                                        view! {
                                            <Show when=move || count_memo.with(Option::is_some)>
                                                <span
                                                    class="af-v2-tab-count"
                                                    data-tone=move || {
                                                        count_memo.with(|count| {
                                                            count.as_ref().and_then(|c| c.tone)
                                                        })
                                                    }
                                                    aria-hidden="true"
                                                >
                                                    {move || {
                                                        count_memo.with(|count| {
                                                            count
                                                                .as_ref()
                                                                .map(|c| c.text.clone())
                                                                .unwrap_or_default()
                                                        })
                                                    }}
                                                </span>
                                            </Show>
                                        }
                                    })}
                                </button>
                            }
                        }
                    />
                }
                .into_any(),
            }}
        </div>
    }
}

#[component]
pub fn TabPanel(
    #[prop(into)] id: Signal<String>,
    #[prop(optional, into)] id_prefix: String,
    children: Children,
) -> impl IntoView {
    let prefix = StoredValue::new(id_prefix);
    view! {
        <div
            role="tabpanel"
            id=move || prefix.with_value(|prefix| tab_dom_id(prefix, "tabpanel", &id.get()))
            aria-labelledby=move || prefix.with_value(|prefix| tab_dom_id(prefix, "tab", &id.get()))
            tabindex="0"
            class="min-w-0 max-w-full space-y-5"
        >
            {children()}
        </div>
    }
}

#[component]
pub fn SearchInput(
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Signal<String>,
    #[prop(optional)] v2: bool,
) -> impl IntoView {
    let (wrap_class, icon_class, input_class) = search_input_classes(v2);
    view! {
        <div class=wrap_class>
            <svg
                class=icon_class
                width="16" height="16" viewBox="0 0 24 24" fill="none"
                stroke="currentColor" stroke-width="1.85" stroke-linecap="round"
                stroke-linejoin="round" aria-hidden="true"
            >
                <circle cx="10.5" cy="10.5" r="6.5"/>
                <path d="m16 16 4.5 4.5"/>
            </svg>
            <input
                type="search"
                aria-label=move || search_accessible_label(&placeholder.get())
                placeholder=move || ui_t(&placeholder.get())
                class=input_class
                prop:value=move || value.get()
                on:input=move |event| value.set(event_target_value(&event))
            />
        </div>
    }
}

#[component]
pub fn SkeletonBox(#[prop(optional, into)] class: String) -> impl IntoView {
    view! {
        <div aria-hidden="true" class=format!("af-skeleton animate-pulse {class}")></div>
    }
}

#[component]
pub fn OverviewSkeleton() -> impl IntoView {
    view! {
        <div role="status" aria-label=move || ui_t("Overview.loading") class="grid grid-cols-1 md:grid-cols-3 gap-5">
            <SkeletonBox class="h-32"/>
            <SkeletonBox class="h-32"/>
            <SkeletonBox class="h-32"/>
            <SkeletonBox class="h-72 md:col-span-3"/>
        </div>
    }
}

#[component]
pub fn EmptyState(
    #[prop(into)] title: Signal<String>,
    #[prop(optional, into)] description: Signal<String>,
    #[prop(optional)] icon: Option<crate::IconName>,
) -> impl IntoView {
    view! {
        <div class="af-empty py-6 min-w-0 max-w-full">
            {icon.map(|name| view! { <crate::Icon name=name class="af-empty-icon" /> })}
            <h3 class="text-sm font-medium text-slate-300">{move || ui_t(&title.get())}</h3>
            <Show when=move || !description.with(String::is_empty)>
                <p class="text-sm text-slate-400 mt-1">{move || ui_t(&description.get())}</p>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_preserves_the_placeholder_accessible_name_and_shared_query_state() {
        let owner = Owner::new();
        owner.with(|| {
            let value = RwSignal::new("active".to_string());
            let props = SearchInputProps::builder()
                .value(value)
                .placeholder("Filter services")
                .build();
            assert_eq!(props.placeholder.get_untracked(), "Filter services");
            assert_eq!(
                search_accessible_label(&props.placeholder.get_untracked()),
                "Filter services"
            );
            value.set("running".into());
            assert_eq!(props.value.get_untracked(), "running");
            props.value.set(String::new());
            assert!(value.get_untracked().is_empty());
            let defaults = SearchInputProps::builder().value(value).build();
            assert_eq!(
                search_accessible_label(&defaults.placeholder.get_untracked()),
                "Search"
            );
        });
    }

    #[test]
    fn badges_keep_label_and_tone_independent_and_support_neutral_state() {
        Owner::new().with(|| {
            for (tone, label) in [
                ("success", "Ready"),
                ("warning", "Queued"),
                ("danger", "Offline"),
            ] {
                let props = BadgeProps::builder().label(label).tone(tone).build();
                assert_eq!(props.label.get_untracked(), label);
                let suffix = match tone {
                    "success" => "ok",
                    "warning" => "warn",
                    _ => "bad",
                };
                assert_eq!(
                    badge_class(&props.tone),
                    format!("af-status af-status-{suffix}")
                );
            }
            let neutral = BadgeProps::builder().label("Unknown").build();
            assert_eq!(badge_class(&neutral.tone), "af-tag");
        });
    }

    #[test]
    fn badge_tones_normalize_supported_aliases_and_reject_untrusted_classes() {
        for (aliases, tone) in [
            (&["amber", "warning"][..], BadgeTone::Warning),
            (&["emerald", "green", "success"][..], BadgeTone::Success),
            (&["rose", "red", "danger"][..], BadgeTone::Danger),
            (&["indigo", "cyan", "info"][..], BadgeTone::Indigo),
            (&["violet", "purple"][..], BadgeTone::Violet),
            (&["muted", "slate"][..], BadgeTone::Muted),
        ] {
            for alias in aliases {
                assert_eq!(BadgeTone::from(*alias), tone);
                assert_eq!(badge_class(alias), badge_class(aliases[0]));
            }
        }
        assert_eq!(BadgeTone::from("  INDIGO  "), BadgeTone::Indigo);
        for unknown in ["", "neutral", "unknown", "fixed inset-0"] {
            assert_eq!(BadgeTone::from(unknown), BadgeTone::Neutral);
            assert_eq!(badge_class(unknown), "af-tag");
        }
    }

    #[test]
    fn status_colours_mean_one_thing_and_facts_never_get_a_dot() {
        // Only the three real states render as a status (dot + word).
        for (tone, class) in [
            ("success", "af-status af-status-ok"),
            ("warning", "af-status af-status-warn"),
            ("danger", "af-status af-status-bad"),
        ] {
            assert_eq!(badge_class(tone), class);
        }
        // Facts, retired violet and the selection colour are tags: a word, no dot.
        for tone in ["", "muted", "slate", "violet", "purple", "indigo", "info"] {
            let class = badge_class(tone);
            assert!(class.starts_with("af-tag"), "{tone}: {class}");
            assert!(!class.contains("af-status"), "{tone}: {class}");
        }
        assert_eq!(badge_class("indigo"), "af-tag af-tag-accent");
        // No capsule class survives in any tone.
        for tone in [
            "", "success", "warning", "danger", "indigo", "violet", "muted",
        ] {
            assert!(!badge_class(tone).contains("badge"), "{tone}");
            assert!(!badge_class(tone).contains("pill"), "{tone}");
        }
    }

    #[test]
    fn connection_labels_preserve_english_defaults_and_translate_all_states() {
        for (state, english) in [
            (ConnectionState::Connected, "API connected"),
            (ConnectionState::Fallback, "Degraded polling"),
            (ConnectionState::Reconnecting, "Retrying"),
            (ConnectionState::Offline, "Offline"),
            (ConnectionState::Connecting, "Reconnecting"),
        ] {
            assert_eq!(connection_label(state, ""), english);
            assert_eq!(connection_label(state, "en"), english);
            for locale in ["de", "dk", "es", "fr", "zh"] {
                assert_ne!(
                    connection_label(state, locale),
                    english,
                    "{locale}: {state:?}"
                );
            }
        }
    }

    #[test]
    fn tab_associations_share_the_default_or_explicit_prefix() {
        assert_eq!(tab_dom_id("", "tab", "graph"), "af-tab-graph");
        assert_eq!(tab_dom_id("", "tabpanel", "graph"), "af-tabpanel-graph");
        assert_eq!(tab_dom_id("topology", "tab", "list"), "topology-tab-list");
        assert_eq!(
            tab_dom_id("topology", "tabpanel", "list"),
            "topology-tabpanel-list"
        );
    }

    #[test]
    fn tabs_bar_counts_prop_is_optional_and_filters_tones_and_empty_values() {
        Owner::new().with(|| {
            let active = RwSignal::new("catalog".to_string());
            let tabs = vec![
                ("catalog".to_string(), "Application catalog".to_string()),
                ("updates".to_string(), "Updates available".to_string()),
                ("plugins".to_string(), "Installed plugins".to_string()),
            ];

            // Backward-compatible omission leaves `counts` as None.
            let without_counts = TabsBarProps::builder()
                .tabs(tabs.clone())
                .active(active)
                .id_prefix("marketplace")
                .build();
            assert!(without_counts.counts.is_none());

            // Passing a Signal or Memo populates `counts` cleanly.
            let count_signal = Signal::derive(|| {
                vec![
                    ("catalog".to_string(), "77".to_string(), None),
                    ("updates".to_string(), "2".to_string(), Some("warn")),
                    ("bad-tab".to_string(), "1".to_string(), Some("bad")),
                    ("accent-tab".to_string(), "3".to_string(), Some("accent")),
                    ("weird-tone".to_string(), "4".to_string(), Some("rainbow")),
                    ("plugins".to_string(), "   ".to_string(), None),
                ]
            });
            let with_counts = TabsBarProps::builder()
                .tabs(tabs.clone())
                .active(active)
                .id_prefix("marketplace")
                .counts(count_signal)
                .build();
            let resolved = with_counts
                .counts
                .expect("counts signal should be present")
                .get_untracked();
            assert_eq!(
                tab_count_for_key(&resolved, "catalog"),
                Some(("77".to_string(), None))
            );
            assert_eq!(
                tab_count_for_key(&resolved, "updates"),
                Some(("2".to_string(), Some("warn")))
            );
            assert_eq!(
                tab_count_for_key(&resolved, "bad-tab"),
                Some(("1".to_string(), Some("bad")))
            );
            assert_eq!(
                tab_count_for_key(&resolved, "accent-tab"),
                Some(("3".to_string(), Some("accent")))
            );
            assert_eq!(
                tab_count_for_key(&resolved, "weird-tone"),
                Some(("4".to_string(), None))
            );
            assert_eq!(tab_count_for_key(&resolved, "plugins"), None);
            assert_eq!(tab_count_for_key(&resolved, "missing"), None);

            let live_counts = RwSignal::new(vec![
                ("catalog".to_string(), "12".to_string(), None),
                ("updates".to_string(), "1".to_string(), Some("warn")),
            ]);
            let memo_counts = Memo::new(move |_| live_counts.get());
            let with_memo = TabsBarProps::builder()
                .tabs(tabs)
                .active(active)
                .counts(memo_counts)
                .build();
            let memo_signal = with_memo.counts.expect("memo counts");
            assert_eq!(memo_signal.get_untracked().len(), 2);

            // `resolve_tab_count` reads reactively via `counts.with(...)` without cloning the Vec.
            let catalog_badge = Memo::new(move |_| resolve_tab_count(memo_signal, "catalog"));
            let updates_badge = Memo::new(move |_| resolve_tab_count(memo_signal, "updates"));
            let plugins_badge = Memo::new(move |_| resolve_tab_count(memo_signal, "plugins"));
            assert_eq!(
                catalog_badge.get_untracked(),
                Some(("12".to_string(), None))
            );
            assert_eq!(
                updates_badge.get_untracked(),
                Some(("1".to_string(), Some("warn")))
            );
            assert_eq!(plugins_badge.get_untracked(), None);

            live_counts.set(vec![
                ("catalog".to_string(), "15".to_string(), None),
                ("updates".to_string(), "0".to_string(), None),
                ("plugins".to_string(), "3".to_string(), Some("accent")),
            ]);
            assert_eq!(
                catalog_badge.get_untracked(),
                Some(("15".to_string(), None))
            );
            assert_eq!(updates_badge.get_untracked(), Some(("0".to_string(), None)));
            assert_eq!(
                plugins_badge.get_untracked(),
                Some(("3".to_string(), Some("accent")))
            );

            // Constructing the single-button view with `counts = None` or `Some` succeeds cleanly.
            let prefix = StoredValue::new("marketplace".to_string());
            let _plain_btn = render_tab_button(
                "catalog".to_string(),
                "Application catalog".to_string(),
                active,
                prefix,
                None,
            );
            let _counted_btn = render_tab_button(
                "catalog".to_string(),
                "Application catalog".to_string(),
                active,
                prefix,
                Some(memo_signal),
            );
        });
    }

    #[test]
    fn action_menu_icon_trigger_is_opt_in() {
        let owner = Owner::new();
        owner.with(|| {
            let default_props = ActionMenuProps::builder()
                .children(Box::new(|| ().into_any()))
                .build();
            assert!(!default_props.icon_trigger);

            let with_icon = ActionMenuProps::builder()
                .icon_trigger(true)
                .children(Box::new(|| ().into_any()))
                .build();
            assert!(with_icon.icon_trigger);
        });
    }

    #[test]
    fn tabs_bar_helpers_preserve_v1_defaults_and_resolve_v2_counts_and_navigation() {
        // Pure helper & props coverage (af-web-ui builds with Leptos `csr` only, so SSR
        // `to_html` cannot execute component `Effect`s or `AnyView`; Playwright e2e 6.1d
        // covers live DOM node stability across polls).
        assert_eq!(tabs_bar_classes(false), ("af-tabs", "af-tab"));
        assert_eq!(tabs_bar_classes(true), ("af-v2-tabs", "af-v2-tab"));
        assert_eq!(resolve_tablist_label(""), None);
        assert_eq!(resolve_tablist_label("   "), None);
        assert_eq!(
            resolve_tablist_label("Network sections"),
            Some("Network sections".to_string())
        );

        let tabs = vec![
            ("wireguard".to_string(), "WireGuard".to_string()),
            ("tailscale".to_string(), "Tailscale".to_string()),
            ("diagnostics".to_string(), "Diagnostics".to_string()),
        ];
        let ids = tabs_bar_ids(&tabs);
        assert_eq!(ids, vec!["wireguard", "tailscale", "diagnostics"]);
        assert_eq!(tabs_bar_fallback_active(&ids, "tailscale"), None);
        assert_eq!(
            tabs_bar_fallback_active(&ids, "removed"),
            Some("wireguard".to_string())
        );
        assert_eq!(tabs_bar_fallback_active(&[], "wireguard"), None);

        assert_eq!(tabs_bar_next_index(3, 0, "ArrowRight"), Some(1));
        assert_eq!(tabs_bar_next_index(3, 2, "ArrowRight"), Some(0));
        assert_eq!(tabs_bar_next_index(3, 0, "ArrowLeft"), Some(2));
        assert_eq!(tabs_bar_next_index(3, 1, "Home"), Some(0));
        assert_eq!(tabs_bar_next_index(3, 1, "End"), Some(2));
        assert_eq!(tabs_bar_next_index(3, 1, "Enter"), None);
        assert_eq!(tabs_bar_next_index(0, 0, "ArrowRight"), None);

        let counts = vec![
            ("wireguard".to_string(), TabCount::neutral(5)),
            ("tailscale".to_string(), TabCount::warn(2)),
            ("outline".to_string(), TabCount::bad(1)),
        ];
        assert_eq!(
            lookup_tab_count(&counts, "wireguard"),
            Some(TabCount {
                text: "5".to_string(),
                tone: None,
            })
        );
        assert_eq!(
            lookup_tab_count(&counts, "tailscale"),
            Some(TabCount {
                text: "2".to_string(),
                tone: Some("warn"),
            })
        );
        assert_eq!(
            lookup_tab_count(&counts, "outline"),
            Some(TabCount {
                text: "1".to_string(),
                tone: Some("bad"),
            })
        );
        assert_eq!(lookup_tab_count(&counts, "diagnostics"), None);
        assert_eq!(TabCount::with_tone("3", Some("warn")), TabCount::warn(3));

        Owner::new().with(|| {
            let active = RwSignal::new("wireguard".to_string());
            let v1 = TabsBarProps::builder()
                .tabs(tabs.clone())
                .active(active)
                .id_prefix("net")
                .build();
            assert!(!v1.v2);
            assert!(v1.aria_label.get_untracked().is_empty());
            assert!(v1.counts.is_none());
            assert!(v1.tab_counts.is_none());
            assert!(v1.tablist_ref.is_none());

            let counts_sig = RwSignal::new(counts);
            let v2 = TabsBarProps::builder()
                .tabs(tabs)
                .active(active)
                .id_prefix("network")
                .aria_label("Network sections")
                .v2(true)
                .tab_counts(counts_sig)
                .tablist_ref(NodeRef::<leptos::html::Div>::new())
                .build();
            assert!(v2.v2);
            assert_eq!(v2.aria_label.get_untracked(), "Network sections");
            assert!(v2.tab_counts.is_some());
            assert!(v2.tablist_ref.is_some());
        });
    }

    #[test]
    fn search_input_v1_stays_unchanged_and_v2_uses_dedicated_classes() {
        let (v1_wrap, v1_icon, v1_input) = search_input_classes(false);
        assert_eq!(
            v1_wrap,
            "af-search-input relative flex items-center min-w-0"
        );
        assert_eq!(
            v1_icon,
            "pointer-events-none absolute left-3 text-slate-400"
        );
        assert_eq!(
            v1_input,
            "af-input obs-search-input pl-9 pr-3 min-w-0 w-full"
        );

        let (v2_wrap, v2_icon, v2_input) = search_input_classes(true);
        assert_eq!(v2_wrap, "af-v2-search");
        assert_eq!(v2_icon, "af-v2-search-icon");
        assert_eq!(v2_input, "af-input af-v2-search-input");
        assert!(!v2_icon.contains("left-3"));
        assert!(!v2_input.contains("pl-9"));

        // SearchInput uses static class lookup; verify default v1 vs v2 props cleanly.
        Owner::new().with(|| {
            let value = RwSignal::new(String::new());
            let v1 = SearchInputProps::builder()
                .value(value)
                .placeholder("Grid.filterRows")
                .build();
            assert!(!v1.v2);

            let v2 = SearchInputProps::builder()
                .value(value)
                .placeholder("Grid.filterRows")
                .v2(true)
                .build();
            assert!(v2.v2);
        });
    }

    #[test]
    fn tabs_bar_icons_prop_is_optional_and_backward_compatible() {
        let owner = Owner::new();
        owner.with(|| {
            let active = RwSignal::new("ws".to_string());
            let default_props = TabsBarProps::builder()
                .tabs(vec![("ws".into(), "Workspace".into())])
                .active(active)
                .build();
            assert!(default_props.icons.get_untracked().is_empty());

            let with_icons = TabsBarProps::builder()
                .tabs(vec![("ws".into(), "Workspace".into())])
                .active(active)
                .icons(vec![("ws".into(), crate::IconName::HardDrive.paths())])
                .build();
            assert_eq!(with_icons.icons.get_untracked().len(), 1);
            assert_eq!(with_icons.icons.get_untracked()[0].0, "ws");
        });
    }

    #[test]
    fn button_tones_map_to_flat_classes_and_data_tones() {
        assert_eq!(button_appearance(true, ""), ("af-btn-primary", None));
        assert_eq!(
            button_appearance(false, "primary"),
            ("af-btn-primary", None)
        );
        assert_eq!(
            button_appearance(false, " PRIMARY "),
            ("af-btn-primary", None)
        );
        assert_eq!(
            button_appearance(false, "danger"),
            ("af-btn", Some("danger"))
        );
        assert_eq!(
            button_appearance(false, " SUCCESS "),
            ("af-btn", Some("success"))
        );
        for neutral in ["", "neutral", "unknown", "fixed inset-0"] {
            assert_eq!(
                button_appearance(false, neutral),
                ("af-btn", None),
                "{neutral:?}"
            );
        }
        assert_eq!(confirm_button_appearance(false), ("af-btn-primary", None));
        assert_eq!(confirm_button_appearance(true), ("af-btn", Some("danger")));
    }

    #[test]
    fn section_and_modal_helpers_emit_one_surface_classes() {
        let section = section_class();
        assert_eq!(section, "af-section min-w-0 max-w-full");
        assert!(
            !section
                .split_whitespace()
                .any(|cls| cls.starts_with("p-") || cls.starts_with("round")),
            "a section draws no box, so it carries no padding box or radius: {section}"
        );
        let dialog_class = modal_dialog_class();
        assert_eq!(dialog_class, "af-modal min-w-0 max-w-full");
        assert!(
            !dialog_class
                .split_whitespace()
                .any(|cls| cls.starts_with("glass-") || cls == "af-section"),
            "modal overlay must never combine with section or legacy glass classes: {dialog_class}"
        );
        assert_eq!(
            modal_close_button_class(),
            "af-btn af-flush-end min-w-10 shrink-0"
        );
    }

    #[test]
    fn section_heading_level_defaults_to_h2_and_clamps_invalid_values() {
        assert_eq!(normalize_heading_level(2), 2);
        assert_eq!(normalize_heading_level(3), 3);
        assert_eq!(normalize_heading_level(4), 4);
        assert_eq!(normalize_heading_level(5), 5);
        assert_eq!(normalize_heading_level(6), 6);
        assert_eq!(normalize_heading_level(0), 2);
        assert_eq!(normalize_heading_level(1), 2);
        assert_eq!(normalize_heading_level(7), 2);
    }
}
