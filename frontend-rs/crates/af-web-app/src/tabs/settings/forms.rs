use super::*;

pub type JsonDraft = RwSignal<FormDraft<Value>>;

static NEXT_SETTING_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// A process-unique DOM id such as `setting-3`, for wiring a row's title and hint
/// to its control (`aria-labelledby` / `aria-describedby`).
pub fn next_setting_id(prefix: &str) -> String {
    let n = NEXT_SETTING_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{prefix}-{n}")
}

pub fn text(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        value => value.to_string(),
    }
}
pub fn draft_value(draft: JsonDraft) -> Value {
    draft.with(|draft| draft.value().unwrap_or(Value::Null))
}
pub fn edit(draft: JsonDraft, key: &str, value: Value) {
    draft.update(|draft| {
        if let Err(error) = draft.edit(key, value) {
            app().toast(tt(app(), &error), true);
        }
    });
}
pub fn poll_resource(resource: ApiResource, milliseconds: u32) {
    poll_resource_when(resource, milliseconds, || true);
}
pub fn poll_resource_when(
    resource: ApiResource,
    milliseconds: u32,
    can_poll: impl Fn() -> bool + 'static,
) {
    let timer = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        milliseconds,
        move || {
            if can_poll() && !resource.loading.get_untracked() {
                resource.refresh();
            }
        },
    )));
    on_cleanup(move || timer.set_value(None));
}
pub fn encode(value: &str) -> String {
    js_sys::encode_uri_component(value)
        .as_string()
        .unwrap_or_default()
}
pub fn bytes(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "Unknown".into();
    }
    let mut number = value;
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut unit = 0;
    while number >= 1024.0 && unit < units.len() - 1 {
        number /= 1024.0;
        unit += 1;
    }
    format!("{number:.1} {}", units[unit])
}
pub fn click_download(url: &str, filename: &str) -> Result<(), String> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| "Browser document unavailable".to_string())?;
    let anchor = document
        .create_element("a")
        .map_err(|_| "Could not create download link")?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "Could not create download link")?;
    anchor.set_href(url);
    anchor.set_download(filename);
    let body = document.body().ok_or("Browser document unavailable")?;
    body.append_child(&anchor)
        .map_err(|_| "Could not attach download link")?;
    anchor.click();
    anchor.remove();
    Ok(())
}
pub fn download_blob(blob: &web_sys::Blob, filename: &str) -> Result<(), String> {
    let url = web_sys::Url::create_object_url_with_blob(blob)
        .map_err(|_| "Could not prepare the download".to_string())?;
    let result = click_download(&url, filename);
    spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(1000).await;
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    result
}
pub fn download_text(content: &str, filename: &str, mime: &str) -> Result<(), String> {
    let parts = js_sys::Array::new();
    parts.push(&wasm_bindgen::JsValue::from_str(content));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options)
        .map_err(|_| "Could not prepare the download".to_string())?;
    download_blob(&blob, filename)
}
#[component]
pub fn ResourceFeedback(resource: ApiResource) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || resource.loading.get() && resource.data.with(Value::is_null)>
            <p role="status" class="text-sm text-[var(--af-fg-muted)] py-3">
                {move || tt(context, "Common.loading")}
            </p>
        </Show>
        <Show when=move || resource.error.get().is_some()>
            <div role="alert" class="af-notice af-notice-danger text-sm my-3 flex flex-wrap items-center gap-3">
                {move || resource.error.get().map(|error| tt(context, &error.message))}
                <button
                    type="button"
                    class="af-btn"
                    on:click=move |_| resource.refresh()
                >
                    {move || tt(context, "Common.retry")}
                </button>
            </div>
        </Show>
    }
}
#[component]
pub fn DraftInput(
    draft: JsonDraft,
    field: &'static str,
    #[prop(into)] label: TextProp,
    #[prop(default = "text")] kind: &'static str,
    #[prop(optional)] id: Option<&'static str>,
    #[prop(optional, into)] placeholder: TextProp,
    #[prop(optional)] required: bool,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
        <label class="block min-w-0">
            <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                {move || tt(context, &label.get())}
            </span>
            <input
                id=id
                class="af-input w-full min-w-0"
                type=kind
                placeholder=move || tt(context, &placeholder.get())
                required=required
                autocomplete=if kind == "password" { "new-password" } else { "off" }
                disabled=move || disabled.get()
                prop:value=move || text(&draft_value(draft), field)
                on:input=move |event| edit(draft, field, json!(event_target_value(&event)))
            />
        </label>
    }
}
#[component]
pub fn DraftSelect(
    draft: JsonDraft,
    field: &'static str,
    #[prop(into)] label: TextProp,
    options: Vec<(&'static str, &'static str)>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
        <label class="block min-w-0">
            <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                {move || tt(context, &label.get())}
            </span>
            <select
                class="af-input w-full min-w-0"
                disabled=move || disabled.get()
                prop:value=move || text(&draft_value(draft), field)
                on:change=move |event| edit(draft, field, json!(event_target_value(&event)))
            >
                {options
                    .into_iter()
                    .map(|(id, label)| {
                        view! {
                            <option value=id>
                                {move || {
                                    if field == "defaultDashboard" {
                                        TabId::from_key(id).localized_label(&context.locale.get())
                                    } else {
                                        tt(context, label)
                                    }
                                }}
                            </option>
                        }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}
/// A boolean `FormDraft` field shown as a labelled switch row. Kept for its
/// existing callers; it renders through [`DraftSwitch`].
#[component]
pub fn DraftCheck(
    draft: JsonDraft,
    field: &'static str,
    #[prop(into)] label: TextProp,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    view! { <DraftSwitch draft field label disabled /> }
}
#[component]
pub fn DraftButtons(
    draft: JsonDraft,
    busy: RwSignal<bool>,
    on_save: Callback<()>,
    #[prop(optional, into)] label: TextProp,
    #[prop(optional, into)] saving_label: TextProp,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional, into)] title: Signal<String>,
    /// A form repeated once per row keeps its save as a text action, so a list
    /// never shows a column of filled buttons.
    #[prop(optional)]
    quiet: bool,
    /// A dialog's action row hangs from the far edge and ends with its save.
    #[prop(optional)]
    dialog: bool,
) -> impl IntoView {
    let context = app();
    let save = view! {
        <button
            type="button"
            class=if quiet { "af-btn" } else { "af-btn-primary" }
            data-tone=quiet.then_some("accent")
            disabled=move || busy.get() || disabled.get() || !draft.with(FormDraft::is_dirty)
            title=move || title.get()
            on:click=move |_| on_save.run(())
        >
            {move || {
                if busy.get() {
                    let label = saving_label.get();
                    if label.is_empty() {
                        tt(context, "Common.saving")
                    } else {
                        tt(context, &label)
                    }
                } else {
                    let label = label.get();
                    if label.is_empty() {
                        tt(context, "Common.saveChanges")
                    } else {
                        tt(context, &label)
                    }
                }
            }}
        </button>
    };
    let discard = view! {
        <button
            type="button"
            class="af-btn"
            disabled=move || busy.get() || !draft.with(FormDraft::is_dirty)
            on:click=move |_| draft.update(FormDraft::reset)
        >
            {move || tt(context, "Common.discardChanges")}
        </button>
    };
    let state = view! {
        <span
            role="status"
            class=move || {
                match (draft.with(FormDraft::is_dirty), dialog) {
                    (true, false) => "text-xs text-[var(--af-status-warn)] ms-2",
                    (false, false) => "text-xs text-[var(--af-fg-muted)] ms-2",
                    // In a dialog on a phone the note takes its own line above the two
                    // buttons, ending on the same edge they do.
                    (true, true) => {
                        "text-xs text-[var(--af-status-warn)] basis-full text-end me-3 sm:basis-auto sm:me-2"
                    }
                    (false, true) => {
                        "text-xs text-[var(--af-fg-muted)] basis-full text-end me-3 sm:basis-auto sm:me-2"
                    }
                }
            }
        >
            {move || {
                if draft.with(FormDraft::is_dirty) {
                    tt(context, "Common.unsavedChanges")
                } else {
                    tt(context, "Common.upToDate")
                }
            }}
        </span>
    };
    if dialog {
        view! { <div class="af-actions af-actions-end mt-5">{state} {discard} {save}</div> }
            .into_any()
    } else {
        view! { <div class="af-actions mt-5">{save} {discard} {state}</div> }.into_any()
    }
}

/// One setting: a title and optional hint on the left, the control (`children`) on
/// the right. Renders an `.af-row`; on a narrow container the control wraps below
/// the text. `title` and `hint` are translated keys or literals (an empty hint is
/// omitted). Pass `title_id` / `hint_id` to reference the text from the control
/// with `aria-labelledby` / `aria-describedby`; `id` and `testid` land on the row. An
/// empty `id`/`testid` string means "none" (lets wrappers forward an `Option`).
#[component]
pub fn SettingRow(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] hint: TextProp,
    #[prop(optional)] id: Option<&'static str>,
    #[prop(optional)] testid: Option<&'static str>,
    #[prop(optional, into)] title_id: String,
    #[prop(optional, into)] hint_id: String,
    children: Children,
) -> impl IntoView {
    let context = app();
    let title_id = (!title_id.is_empty()).then_some(title_id);
    let hint_id = (!hint_id.is_empty()).then_some(hint_id);
    let id = id.filter(|value| !value.is_empty());
    let testid = testid.filter(|value| !value.is_empty());
    view! {
        <div class="af-row af-setting-row" id=id data-testid=testid>
            <div class="af-setting-text">
                <p class="af-item-title" id=title_id>
                    {move || tt(context, &title.get())}
                </p>
                {move || {
                    let hint = tt(context, &hint.get());
                    (!hint.is_empty())
                        .then(|| {
                            view! {
                                <p
                                    class="text-xs text-[var(--af-fg-muted)] break-words"
                                    id=hint_id.clone()
                                >
                                    {hint}
                                </p>
                            }
                        })
                }}
            </div>
            <div class="af-setting-control">{children()}</div>
        </div>
    }
}

/// A switch: an `.af-btn[role=switch]` with `aria-checked`. Space and Enter toggle
/// it natively (it is a button) and each toggle ticks the haptic. Name it with
/// `labelledby` (an element id) or `label` (`aria-label`); `describedby` points at a
/// hint id. `on_toggle` receives the new state.
#[component]
pub fn SettingSwitch(
    #[prop(into)] checked: Signal<bool>,
    on_toggle: Callback<bool>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional, into)] label: TextProp,
    #[prop(optional, into)] labelledby: String,
    #[prop(optional, into)] describedby: String,
    #[prop(optional)] id: Option<&'static str>,
    #[prop(optional)] testid: Option<&'static str>,
) -> impl IntoView {
    let context = app();
    let labelledby = (!labelledby.is_empty()).then_some(labelledby);
    let describedby = (!describedby.is_empty()).then_some(describedby);
    let has_label = labelledby.is_none();
    let id = id.filter(|value| !value.is_empty());
    let testid = testid.filter(|value| !value.is_empty());
    view! {
        <button
            type="button"
            role="switch"
            class="af-btn"
            id=id
            data-testid=testid
            aria-checked=move || if checked.get() { "true" } else { "false" }
            aria-labelledby=labelledby
            aria-describedby=describedby
            aria-label=move || {
                let text = tt(context, &label.get());
                (has_label && !text.is_empty()).then_some(text)
            }
            disabled=move || disabled.get()
            on:click=move |_| {
                context.haptic(6);
                on_toggle.run(!checked.get_untracked());
            }
        ></button>
    }
}

/// A `SettingRow` whose control is a `<select>` (`children` are its options).
/// The select takes `id`; the row title (`{id}-label`) names it and the hint
/// (`{id}-desc`) describes it.
#[component]
pub fn SelectRow(
    title: &'static str,
    #[prop(optional)] hint: &'static str,
    id: &'static str,
    #[prop(into)] value: Signal<String>,
    on_change: Callback<String>,
    children: Children,
) -> impl IntoView {
    let title_id = format!("{id}-label");
    let hint_id = format!("{id}-desc");
    let describedby = (!hint.is_empty()).then(|| hint_id.clone());
    view! {
        <SettingRow title hint title_id=title_id.clone() hint_id=hint_id>
            <select
                id=id
                class="af-input"
                aria-labelledby=title_id
                aria-describedby=describedby
                prop:value=move || value.get()
                on:change=move |event| on_change.run(event_target_value(&event))
            >
                {children()}
            </select>
        </SettingRow>
    }
}

/// A `SettingRow` whose control is a `SettingSwitch` bound to `checked` /
/// `on_toggle`. The switch's accessible name is the row title and its description
/// is the hint, so `getByLabel(<title>)` finds it. `input_id` sets the switch's DOM
/// id for callers that target it by id.
#[component]
pub fn SwitchRow(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] hint: TextProp,
    #[prop(into)] checked: Signal<bool>,
    on_toggle: Callback<bool>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] input_id: Option<&'static str>,
    #[prop(optional)] id: Option<&'static str>,
    #[prop(optional)] testid: Option<&'static str>,
) -> impl IntoView {
    let context = app();
    let title_id = next_setting_id("setting-title");
    let hint_id = next_setting_id("setting-hint");
    let has_hint = !tt(context, &hint.get()).is_empty();
    let describedby = if has_hint {
        hint_id.clone()
    } else {
        String::new()
    };
    view! {
        <SettingRow title hint id=id.unwrap_or("") testid=testid.unwrap_or("") title_id=title_id.clone() hint_id=hint_id>
            <SettingSwitch
                checked
                on_toggle
                disabled
                labelledby=title_id
                describedby=describedby
                id=input_id.unwrap_or("")
            />
        </SettingRow>
    }
}

/// A `SwitchRow` bound to a boolean field of a `FormDraft`; toggling edits the
/// draft (validated like any other draft field).
#[component]
pub fn DraftSwitch(
    draft: JsonDraft,
    field: &'static str,
    #[prop(into)] label: TextProp,
    #[prop(optional, into)] hint: TextProp,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] input_id: Option<&'static str>,
) -> impl IntoView {
    let checked = Signal::derive(move || draft_value(draft)[field].as_bool().unwrap_or(false));
    let on_toggle = Callback::new(move |value: bool| edit(draft, field, json!(value)));
    view! { <SwitchRow title=label hint checked on_toggle disabled input_id=input_id.unwrap_or("") /> }
}

/// A labelled read-only value with one quiet "Copy" action. Copies to the
/// clipboard and toasts "Copied", or an error toast when the clipboard is
/// unavailable. `mono` (default true) sets the value in the monospace face.
#[component]
pub fn CopyField(
    #[prop(into)] label: TextProp,
    #[prop(into)] value: Signal<String>,
    #[prop(default = true)] mono: bool,
    #[prop(optional)] testid: Option<&'static str>,
) -> impl IntoView {
    let context = app();
    let testid = testid.filter(|value| !value.is_empty());
    let title_id = next_setting_id("copy-label");
    let value_class = if mono {
        "min-w-0 flex-1 break-all text-sm font-mono text-[var(--af-fg-secondary)]"
    } else {
        "min-w-0 flex-1 break-words text-sm text-[var(--af-fg-secondary)]"
    };
    let copy = move |_| {
        let text = value.get_untracked();
        if text.is_empty() {
            return;
        }
        spawn_local(async move {
            let Some(window) = web_sys::window() else {
                context.toast(tt(context, "SettingsUi.copyFailed"), true);
                return;
            };
            match JsFuture::from(window.navigator().clipboard().write_text(&text)).await {
                Ok(_) => context.toast(tt(context, "SettingsUi.copied"), false),
                Err(_) => context.toast(tt(context, "SettingsUi.copyFailed"), true),
            }
        });
    };
    view! {
        <div class="min-w-0" data-testid=testid>
            <p class="block text-xs text-[var(--af-fg-muted)] mb-1.5" id=title_id.clone()>
                {move || tt(context, &label.get())}
            </p>
            <div class="flex items-center gap-3 min-w-0">
                <code class=value_class aria-labelledby=title_id>
                    {move || value.get()}
                </code>
                <button
                    type="button"
                    class="af-btn shrink-0"
                    disabled=move || value.with(String::is_empty)
                    on:click=copy
                >
                    {move || tt(context, "SettingsUi.copy")}
                </button>
            </div>
        </div>
    }
}

/// A page-top strip of facts: an `.af-hairline-grid` of [`SummaryTile`]s.
#[component]
pub fn SummaryStrip(children: Children) -> impl IntoView {
    view! { <div class="af-hairline-grid grid-cols-2 xl:grid-cols-4 min-w-0">{children()}</div> }
}

/// One fact in a [`SummaryStrip`]: a small caps `label`, a `value`, and an optional
/// muted `hint` (omitted when empty).
#[component]
pub fn SummaryTile(
    #[prop(into)] label: TextProp,
    #[prop(into)] value: Signal<String>,
    #[prop(optional, into)] hint: TextProp,
) -> impl IntoView {
    let context = app();
    view! {
        <div class="af-tile">
            <p class="af-caps">{move || tt(context, &label.get())}</p>
            <p class="af-item-title mt-1 break-words">{move || value.get()}</p>
            {move || {
                let hint = tt(context, &hint.get());
                (!hint.is_empty())
                    .then(|| {
                        view! {
                            <p class="text-xs text-[var(--af-fg-muted)] mt-0.5 break-words">
                                {hint}
                            </p>
                        }
                    })
            }}
        </div>
    }
}

#[cfg(test)]
mod primitive_tests {
    use super::next_setting_id;

    #[test]
    fn setting_ids_are_unique_and_prefixed() {
        let a = next_setting_id("setting-title");
        let b = next_setting_id("setting-title");
        assert_ne!(a, b);
        assert!(a.starts_with("setting-title-"));
    }
}
