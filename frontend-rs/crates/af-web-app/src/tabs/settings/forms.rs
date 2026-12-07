use super::*;
use af_web_ui::{Icon, IconName};

pub type JsonDraft = RwSignal<FormDraft<Value>>;

/// Context the Settings page provides to its subtree. The widgets in this file are
/// shared with v1 pages (Network, Quotas, Users, Tailscale…), whose markup must not
/// change: inside this context they drop their Tailwind type and colour utilities so
/// the scoped `[data-ui="v2"]` rules apply.
#[derive(Clone, Copy)]
pub struct SettingsV2;

fn in_settings_v2() -> bool {
    use_context::<SettingsV2>().is_some()
}

// v1-default-classes: begin (design_contract.rs allows colour utilities only between these markers)
const V1_LOADING: &str = "text-sm text-[var(--af-fg-muted)] py-3";
const V1_FIELD_LABEL: &str = "block text-xs text-[var(--af-fg-muted)] mb-1.5";
const V1_ROW_HINT: &str = "text-xs text-[var(--af-fg-muted)] break-words";
const V1_STATE_DIRTY: &str = "text-xs text-[var(--af-status-warn)] ms-2";
const V1_STATE_CLEAN: &str = "text-xs text-[var(--af-fg-muted)] ms-2";
// In a dialog on a phone the note takes its own line above the two buttons, ending on
// the same edge they do.
const V1_DIALOG_STATE_DIRTY: &str =
    "text-xs text-[var(--af-status-warn)] basis-full text-end me-3 sm:basis-auto sm:me-2";
const V1_DIALOG_STATE_CLEAN: &str =
    "text-xs text-[var(--af-fg-muted)] basis-full text-end me-3 sm:basis-auto sm:me-2";
// v1-default-classes: end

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
    let v2 = in_settings_v2();
    let retry = move || {
        let retry_class = if v2 { "af-btn af-v2-btn--sm" } else { "af-btn" };
        view! {
            <button type="button" class=retry_class on:click=move |_| resource.refresh()>
                {move || tt(context, "Common.retry")}
            </button>
        }
    };
    let message = move || {
        resource
            .error
            .get()
            .map(|error| tt(context, &error.message))
    };
    view! {
        <Show when=move || resource.loading.get() && resource.data.with(Value::is_null)>
            <p role="status" class=if v2 { "af-set-loading" } else { V1_LOADING }>
                {move || tt(context, "Common.loading")}
            </p>
        </Show>
        <Show when=move || resource.error.get().is_some()>
            {if v2 {
                view! {
                    <div
                        role="alert"
                        class="af-notice af-notice-danger af-v2-callout af-set-resource-error"
                        data-tone="bad"
                    >
                        <Icon name=IconName::CircleAlert />
                        <span>{message} {retry()}</span>
                    </div>
                }
                    .into_any()
            } else {
                view! {
                    <div role="alert" class="af-notice af-notice-danger text-sm my-3 flex flex-wrap items-center gap-3">
                        {message}
                        {retry()}
                    </div>
                }
                    .into_any()
            }}
        </Show>
    }
}
/// The wrapper and label classes of a draft field; v1 pages keep their own markup.
fn field_classes(v2: bool) -> (&'static str, &'static str) {
    if v2 {
        ("af-v2-field-compat block min-w-0", "af-v2-field-label")
    } else {
        ("block min-w-0", V1_FIELD_LABEL)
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
    #[prop(optional)] mono: bool,
) -> impl IntoView {
    let context = app();
    let input_class = if mono {
        "af-input af-v2-input--mono w-full min-w-0"
    } else {
        "af-input w-full min-w-0"
    };
    let (field_class, label_class) = field_classes(in_settings_v2());
    view! {
        <label class=field_class>
            <span class=label_class>
                {move || tt(context, &label.get())}
            </span>
            <input
                id=id
                class=input_class
                type=kind
                placeholder=move || tt(context, &placeholder.get())
                required=required
                autocomplete=if kind == "password" { "new-password" } else { "off" }
                spellcheck=mono.then_some("false")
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
    #[prop(optional)] hide_label: bool,
) -> impl IntoView {
    let context = app();
    let (field_class, label_class) = field_classes(in_settings_v2());
    let span_class = if hide_label { "sr-only" } else { label_class };
    view! {
        <label class=field_class>
            <span class=span_class>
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
    /// Render as a Settings v2 panel footer (`.af-set-foot`): status with icon/dot
    /// on the left, ghost Discard + Save on the right. Default `false` preserves
    /// v1 pages (Quotas, Users, Network) unchanged.
    #[prop(optional)]
    footer: bool,
) -> impl IntoView {
    let context = app();
    let v2_dialog = dialog && in_settings_v2();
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
            data-variant=(footer || v2_dialog).then_some("ghost")
            disabled=move || busy.get() || !draft.with(FormDraft::is_dirty)
            on:click=move |_| draft.update(FormDraft::reset)
        >
            {move || tt(context, "Common.discardChanges")}
        </button>
    };
    if footer || v2_dialog {
        let blocked =
            move || draft.with(FormDraft::is_dirty) && disabled.get() && !title.get().is_empty();
        let state = view! {
            <span
                role="status"
                class="af-set-foot-state"
                data-dirty=move || draft.with(FormDraft::is_dirty).then_some("true")
                data-blocked=move || blocked().then_some("true")
            >
                {move || {
                    if blocked() {
                        view! {
                            <Icon name=IconName::CircleAlert class="af-set-inline-icon" />
                            <span>{move || title.get()}</span>
                        }
                            .into_any()
                    } else {
                        view! {
                            <Show
                                when=move || draft.with(FormDraft::is_dirty)
                                fallback=move || view! { <Icon name=IconName::Check /> }
                            >
                                <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                            </Show>
                            <span>
                                {move || {
                                    if draft.with(FormDraft::is_dirty) {
                                        tt(context, "Common.unsavedChanges")
                                    } else {
                                        tt(context, "Common.upToDate")
                                    }
                                }}
                            </span>
                        }
                            .into_any()
                    }
                }}
            </span>
        };
        let row_class = if v2_dialog {
            "af-actions af-actions-end af-set-modal-foot"
        } else {
            "af-actions af-set-foot"
        };
        return view! {
            <div
                class=row_class
                data-dirty=move || draft.with(FormDraft::is_dirty).then_some("true")
            >
                {state} {discard} {save}
            </div>
        }
        .into_any();
    }
    let state = view! {
        <span
            role="status"
            class=move || {
                match (draft.with(FormDraft::is_dirty), dialog) {
                    (true, false) => V1_STATE_DIRTY,
                    (false, false) => V1_STATE_CLEAN,
                    (true, true) => V1_DIALOG_STATE_DIRTY,
                    (false, true) => V1_DIALOG_STATE_CLEAN,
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

/// The classes of the parts of a [`SettingRow`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SettingRowClasses {
    pub row: String,
    pub text: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
    pub control: &'static str,
}

/// Pure helper computing the classes for [`SettingRow`]. The Settings hook classes
/// exist only on the Settings v2 path: v1 pages keep their markup unchanged.
pub(crate) fn setting_row_classes(v2: bool, switch_row: bool, extra: &str) -> SettingRowClasses {
    let mut row = String::from("af-row af-setting-row");
    if v2 {
        row.push_str(" af-set-row");
        if switch_row {
            row.push_str(" af-set-row--switch");
        }
    }
    let extra = extra.trim();
    if !extra.is_empty() {
        row.push(' ');
        row.push_str(extra);
    }
    if v2 {
        SettingRowClasses {
            row,
            text: "af-setting-text af-set-row-text",
            title: "af-item-title af-set-row-title",
            hint: "af-set-row-desc break-words",
            control: "af-setting-control af-set-row-control",
        }
    } else {
        SettingRowClasses {
            row,
            text: "af-setting-text",
            title: "af-item-title",
            hint: V1_ROW_HINT,
            control: "af-setting-control",
        }
    }
}

/// A Settings v2 group: `<section class="af-section af-set-group">` with an
/// `h4.af-section-title` heading (configurable via `heading_level`), optional
/// faint description, optional right-aligned `tools` slot, and an `.af-v2-panel.af-set-list`
/// body (pass `panel=false` when children manage their own panel layout).
/// `description_view` replaces the text description when it needs markup, and
/// `description_testid` names the description paragraph.
#[component]
pub fn SettingsGroup(
    #[prop(optional, into)] title: TextProp,
    #[prop(optional, into)] description: TextProp,
    #[prop(optional)] description_view: Option<ViewFn>,
    #[prop(optional)] description_testid: Option<&'static str>,
    #[prop(optional, into)] tools: Option<ViewFn>,
    #[prop(default = true)] panel: bool,
    #[prop(default = 4)] heading_level: u8,
    #[prop(optional, into)] class: String,
    children: Children,
) -> impl IntoView {
    let context = app();
    let section_class = if class.trim().is_empty() {
        "af-section af-set-group min-w-0 max-w-full".to_string()
    } else {
        format!(
            "af-section af-set-group min-w-0 max-w-full {}",
            class.trim()
        )
    };
    let level = match heading_level {
        2..=6 => heading_level,
        _ => 4,
    };
    let has_tools = tools.is_some();
    let has_description_view = description_view.is_some();
    let title_for_vis = title.clone();
    let desc_for_vis = description.clone();
    let head_visible = move || {
        has_tools
            || has_description_view
            || !tt(context, &title_for_vis.get()).is_empty()
            || !tt(context, &desc_for_vis.get()).is_empty()
    };
    let body = if panel {
        view! { <div class="af-v2-panel af-set-list">{children()}</div> }.into_any()
    } else {
        children().into_any()
    };
    view! {
        <section class=section_class>
            <Show when=head_visible>
                {
                    let title = title.clone();
                    let description = description.clone();
                    let tools = tools.clone();
                    let description_view = description_view.clone();
                    view! {
                        <div class="af-section-head af-set-group-head">
                            <div class="af-set-group-head-text min-w-0">
                                {move || {
                                    let text = tt(context, &title.get());
                                    (!text.is_empty()).then(|| match level {
                                        2 => view! { <h2 class="af-section-title">{text}</h2> }.into_any(),
                                        3 => view! { <h3 class="af-section-title">{text}</h3> }.into_any(),
                                        5 => view! { <h5 class="af-section-title">{text}</h5> }.into_any(),
                                        6 => view! { <h6 class="af-section-title">{text}</h6> }.into_any(),
                                        _ => view! { <h4 class="af-section-title">{text}</h4> }.into_any(),
                                    })
                                }}
                                {match description_view {
                                    Some(render) => {
                                        view! {
                                            <p class="af-set-group-desc" data-testid=description_testid>
                                                {render.run()}
                                            </p>
                                        }
                                            .into_any()
                                    }
                                    None => {
                                        (move || {
                                            let text = tt(context, &description.get());
                                            (!text.is_empty())
                                                .then(|| {
                                                    view! {
                                                        <p
                                                            class="af-set-group-desc"
                                                            data-testid=description_testid
                                                        >
                                                            {text}
                                                        </p>
                                                    }
                                                })
                                        })
                                            .into_any()
                                    }
                                }}
                            </div>
                            {tools
                                .map(|render| view! { <div class="af-set-group-tools">{render.run()}</div> })}
                        </div>
                    }
                }
            </Show>
            {body}
        </section>
    }
}

/// A UI v2 left-rule callout (`.af-v2-callout`) with a tone icon
/// (`"accent"`, `"warn"`, `"bad"`, `"ok"`).
#[component]
pub fn SettingsCallout(
    #[prop(default = "accent")] tone: &'static str,
    #[prop(default = "status")] role: &'static str,
    #[prop(optional)] testid: Option<&'static str>,
    #[prop(optional, into)] class: String,
    children: Children,
) -> impl IntoView {
    let icon = match tone {
        "warn" | "bad" => IconName::CircleAlert,
        "ok" => IconName::Check,
        _ => IconName::Info,
    };
    let cls = if class.trim().is_empty() {
        "af-v2-callout".to_string()
    } else {
        format!("af-v2-callout {}", class.trim())
    };
    let testid = testid.filter(|value| !value.is_empty());
    let role = (!role.is_empty()).then_some(role);
    view! {
        <div role=role class=cls data-tone=tone data-testid=testid>
            <Icon name=icon />
            <div class="min-w-0">{children()}</div>
        </div>
    }
}

/// The one empty state of a Settings group: a quiet title (a heading at
/// `heading_level` 3..=6, default 5, one below the group's `h4`) and an optional
/// description. Put it inside the group's panel.
#[component]
pub fn SettingsEmpty(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] description: TextProp,
    #[prop(default = 5)] heading_level: u8,
) -> impl IntoView {
    let context = app();
    let heading = move || tt(context, &title.get());
    let heading = match heading_level {
        3 => view! { <h3 class="af-set-empty-title">{heading}</h3> }.into_any(),
        4 => view! { <h4 class="af-set-empty-title">{heading}</h4> }.into_any(),
        6 => view! { <h6 class="af-set-empty-title">{heading}</h6> }.into_any(),
        _ => view! { <h5 class="af-set-empty-title">{heading}</h5> }.into_any(),
    };
    view! {
        <div class="af-empty af-set-empty">
            {heading}
            {move || {
                let text = tt(context, &description.get());
                (!text.is_empty()).then(|| view! { <p>{text}</p> })
            }}
        </div>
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
    #[prop(optional)] switch_row: bool,
    #[prop(optional, into)] class: String,
    children: Children,
) -> impl IntoView {
    let context = app();
    let classes = setting_row_classes(in_settings_v2(), switch_row, &class);
    let hint_class = classes.hint;
    let title_id = (!title_id.is_empty()).then_some(title_id);
    let hint_id = (!hint_id.is_empty()).then_some(hint_id);
    let id = id.filter(|value| !value.is_empty());
    let testid = testid.filter(|value| !value.is_empty());
    view! {
        <div class=classes.row id=id data-testid=testid>
            <div class=classes.text>
                <p class=classes.title id=title_id>
                    {move || tt(context, &title.get())}
                </p>
                {move || {
                    let hint = tt(context, &hint.get());
                    (!hint.is_empty())
                        .then(|| {
                            view! {
                                <p class=hint_class id=hint_id.clone()>
                                    {hint}
                                </p>
                            }
                        })
                }}
            </div>
            <div class=classes.control>{children()}</div>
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
        <SettingRow
            title
            hint
            id=id.unwrap_or("")
            testid=testid.unwrap_or("")
            title_id=title_id.clone()
            hint_id=hint_id
            switch_row=true
        >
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

/// Characters a long value may wrap after.
const BREAK_AFTER: [char; 7] = ['/', '_', '.', '?', '&', '=', ':'];
/// The longest `--flag` or `<placeholder>` that is held on one line. Anything longer
/// (a secret that happens to start with a dash) wraps like any other value.
const KEEP_LIMIT: usize = 32;

/// One run of a displayed value.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ValuePart<'a> {
    /// Whitespace, kept verbatim: always a break point.
    #[cfg_attr(not(test), allow(dead_code))]
    Space(&'a str),
    /// Moves to the next line whole; splits only when wider than the whole box.
    Piece(&'a str),
    /// A command flag or `<placeholder>`: never splits.
    Keep(&'a str),
}

/// Splits `value` at the places it may wrap: whitespace, and after a run of
/// [`BREAK_AFTER`] characters (outside `<…>`). A dot that follows a slash stays with
/// the name it starts (`/.well-known`). Joining the parts gives `value` back.
#[cfg(test)]
pub(crate) fn value_parts(value: &str) -> Vec<ValuePart<'_>> {
    let mut parts = Vec::new();
    let mut rest = value;
    while let Some(first) = rest.chars().next() {
        let space = first.is_whitespace();
        let end = rest
            .find(|c: char| c.is_whitespace() != space)
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        if space {
            parts.push(ValuePart::Space(run));
        } else {
            push_word(run, &mut parts);
        }
    }
    parts
}

fn push_word<'a>(word: &'a str, parts: &mut Vec<ValuePart<'a>>) {
    let mut start = 0;
    let mut placeholder = false;
    let mut previous = None;
    let mut chars = word.char_indices().peekable();
    while let Some((index, current)) = chars.next() {
        match current {
            '<' => placeholder = true,
            '>' => placeholder = false,
            _ => {}
        }
        let before = previous.replace(current);
        if placeholder || !BREAK_AFTER.contains(&current) {
            continue;
        }
        let Some(&(_, next)) = chars.peek() else {
            continue;
        };
        // "com/" then ".well-known/"; otherwise a run of separators stays together.
        let before_dot_name = current == '/' && next == '.';
        let inside_run = BREAK_AFTER.contains(&next);
        let dot_of_name = current == '.' && before == Some('/');
        if !before_dot_name && (inside_run || dot_of_name) {
            continue;
        }
        let end = index + current.len_utf8();
        parts.push(value_part(&word[start..end], start == 0));
        start = end;
    }
    if start < word.len() {
        parts.push(value_part(&word[start..], start == 0));
    }
}

fn value_part(piece: &str, starts_word: bool) -> ValuePart<'_> {
    let flag = starts_word && piece.starts_with('-');
    let placeholder = piece.contains('<') && piece.contains('>');
    if (flag || placeholder) && piece.chars().count() <= KEEP_LIMIT {
        ValuePart::Keep(piece)
    } else {
        ValuePart::Piece(piece)
    }
}

/// Splits `value` into whitespace runs and per-word segment lists so a word
/// wraps onto its own line before breaking internally at separator `<wbr>`s.
fn word_tokens(value: &str) -> Vec<Result<&str, Vec<ValuePart<'_>>>> {
    let mut tokens = Vec::new();
    let mut rest = value;
    while let Some(first) = rest.chars().next() {
        let space = first.is_whitespace();
        let end = rest
            .find(|c: char| c.is_whitespace() != space)
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        if space {
            tokens.push(Ok(run));
        } else {
            let mut parts = Vec::new();
            push_word(run, &mut parts);
            tokens.push(Err(parts));
        }
    }
    tokens
}

/// The text of a value that must stay readable at any width, split so it wraps
/// at spaces first and breaks inside a token (at `<wbr>`) only when the token
/// alone is wider than the line. Put it inside an element with `af-set-wrap`;
/// the element's `textContent` is exactly `value`.
pub fn wrapped_value(value: &str) -> impl IntoView + use<> {
    word_tokens(value)
        .into_iter()
        .map(|token| match token {
            Ok(space) => space.to_string().into_any(),
            Err(parts) => {
                if parts.len() == 1 && matches!(parts[0], ValuePart::Keep(_)) {
                    let ValuePart::Keep(piece) = parts[0] else {
                        unreachable!()
                    };
                    view! { <span class="af-set-seg af-set-seg--keep">{piece.to_string()}</span> }
                        .into_any()
                } else {
                    let body = parts
                        .into_iter()
                        .enumerate()
                        .map(|(idx, part)| {
                            let piece = match part {
                                ValuePart::Keep(p) => view! {
                                    <span class="af-set-seg--keep">{p.to_string()}</span>
                                }
                                .into_any(),
                                ValuePart::Piece(p) | ValuePart::Space(p) => {
                                    p.to_string().into_any()
                                }
                            };
                            view! {
                                {(idx > 0).then(|| view! { <wbr /> })}
                                {piece}
                            }
                        })
                        .collect_view();
                    view! { <span class="af-set-seg">{body}</span> }.into_any()
                }
            }
        })
        .collect_view()
}

/// A labelled read-only value with one quiet "Copy" action. Copies to the
/// clipboard and toasts "Copied", or an error toast when the clipboard is
/// unavailable. `mono` (default true) sets the value in the monospace face. The
/// value is never cut: it wraps between tokens ([`wrapped_value`]). `icon_only`
/// draws the button as an icon beside the value at every width.
#[component]
pub fn CopyField(
    #[prop(into)] label: TextProp,
    #[prop(into)] value: Signal<String>,
    #[prop(default = true)] mono: bool,
    #[prop(optional)] testid: Option<&'static str>,
    #[prop(optional)] icon_only: bool,
    #[prop(optional)] raw_label: bool,
    #[prop(default = None)] badge: Option<(&'static str, Option<&'static str>)>,
) -> impl IntoView {
    let context = app();
    let testid = testid.filter(|value| !value.is_empty());
    let title_id = next_setting_id("copy-label");
    let value_class = if mono {
        "af-set-copy-value af-set-wrap"
    } else {
        "af-set-copy-value af-set-copy-value--text af-set-wrap"
    };
    let row_class = if icon_only {
        "af-set-copy af-set-copy--icon"
    } else {
        "af-set-copy"
    };
    let label_for_text = label.clone();
    let label_for_aria = label;
    let resolved_label = move || {
        let raw = label_for_text.get();
        if raw_label {
            raw.to_string()
        } else {
            tt(context, &raw)
        }
    };
    let copy_aria = move || {
        let raw = label_for_aria.get();
        let name = if raw_label {
            raw.to_string()
        } else {
            tt(context, &raw)
        };
        tt_with(context, "Copy {label}", &[("label", &name)])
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
    let label_view = if let Some((badge_key, tone)) = badge {
        view! {
            <div class="af-set-copy-label-row">
                <p class="af-set-copy-label" id=title_id.clone()>
                    {resolved_label}
                </p>
                <span class="af-v2-chip af-v2-chip--sm" data-tone=tone>
                    {move || tt(context, badge_key)}
                </span>
            </div>
        }
        .into_any()
    } else {
        view! {
            <p class="af-set-copy-label" id=title_id.clone()>
                {resolved_label}
            </p>
        }
        .into_any()
    };
    view! {
        <div class="af-v2-field min-w-0" data-testid=testid>
            {label_view}
            <div class=row_class>
                <code class=value_class role="group" aria-labelledby=title_id>
                    {move || value.with(|value| wrapped_value(value))}
                </code>
                <button
                    type="button"
                    class="af-btn af-v2-btn--sm shrink-0"
                    aria-label=copy_aria.clone()
                    title=move || icon_only.then(&copy_aria)
                    disabled=move || value.with(String::is_empty)
                    on:click=copy
                >
                    <Icon name=IconName::Copy />
                    <span class:sr-only=icon_only aria-hidden=(!icon_only).then_some("true")>
                        {move || tt(context, "SettingsUi.copy")}
                    </span>
                </button>
            </div>
        </div>
    }
}

#[cfg(test)]
mod primitive_tests {
    use super::{
        field_classes, next_setting_id, setting_row_classes, value_parts, word_tokens, ValuePart,
        V1_FIELD_LABEL,
    };

    #[test]
    fn setting_ids_are_unique_and_prefixed() {
        let a = next_setting_id("setting-title");
        let b = next_setting_id("setting-title");
        assert_ne!(a, b);
        assert!(a.starts_with("setting-title-"));
    }

    #[test]
    fn v1_pages_get_their_own_markup_and_settings_gets_the_hooks() {
        let v1 = setting_row_classes(false, true, "");
        assert_eq!(v1.row, "af-row af-setting-row");
        assert_eq!(v1.text, "af-setting-text");
        assert_eq!(v1.title, "af-item-title");
        assert_eq!(v1.hint, "text-xs text-[var(--af-fg-muted)] break-words");
        assert_eq!(v1.control, "af-setting-control");
        assert_eq!(field_classes(false), ("block min-w-0", V1_FIELD_LABEL));
        assert!(!V1_FIELD_LABEL
            .split_whitespace()
            .any(|class| class.starts_with("af-")));

        assert_eq!(
            setting_row_classes(true, false, "").row,
            "af-row af-setting-row af-set-row"
        );
        assert_eq!(
            setting_row_classes(true, true, "").row,
            "af-row af-setting-row af-set-row af-set-row--switch"
        );
        assert_eq!(
            setting_row_classes(true, false, " custom ").row,
            "af-row af-setting-row af-set-row custom"
        );
        assert_eq!(field_classes(true).1, "af-v2-field-label");
    }

    fn pieces(value: &str) -> Vec<&str> {
        value_parts(value)
            .into_iter()
            .filter_map(|part| match part {
                ValuePart::Space(_) => None,
                ValuePart::Piece(piece) | ValuePart::Keep(piece) => Some(piece),
            })
            .collect()
    }

    fn kept(value: &str) -> Vec<&str> {
        value_parts(value)
            .into_iter()
            .filter_map(|part| match part {
                ValuePart::Keep(piece) => Some(piece),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn commands_keep_their_flags_and_placeholders_whole() {
        let command = "sudo af backup restore <backup_file.name> --apply";
        assert_eq!(
            pieces(command),
            [
                "sudo",
                "af",
                "backup",
                "restore",
                "<backup_file.name>",
                "--apply"
            ]
        );
        assert_eq!(kept(command), ["<backup_file.name>", "--apply"]);
        assert_eq!(pieces("--target=/srv/data"), ["--target=/", "srv/", "data"]);
        assert_eq!(kept("--target=/srv/data"), ["--target=/"]);
    }

    #[test]
    fn long_values_break_after_separators_only() {
        assert_eq!(
            pieces("https://atlas.example.com/.well-known/openid-configuration"),
            [
                "https://",
                "atlas.",
                "example.",
                "com/",
                ".well-known/",
                "openid-configuration"
            ]
        );
        assert_eq!(
            pieces("aetherflow_backup_20261203_030000.sqlite"),
            ["aetherflow_", "backup_", "20261203_", "030000.", "sqlite"]
        );
        assert_eq!(
            pieces("/var/lib/aetherflow/ai-cli."),
            ["/", "var/", "lib/", "aetherflow/", "ai-cli."]
        );
        assert_eq!(
            pieces("OIDC_CLIENT_ID=af-1?a=b&c=d"),
            ["OIDC_", "CLIENT_", "ID=", "af-1?", "a=", "b&", "c=", "d"]
        );
    }

    #[test]
    fn a_long_token_that_starts_with_a_dash_may_still_wrap() {
        let secret = "-Zx9k2LmQ4rT7vB1nH6pS3dF8gJ0aW5cY-Zx9k2LmQ4rT7vB1nH6";
        assert_eq!(value_parts(secret), [ValuePart::Piece(secret)]);
    }

    #[test]
    fn the_parts_join_back_into_the_value() {
        for value in [
            "",
            "  openid profile  email ",
            "A=https://x.y/z\nB=é_ü.ß:\n",
            "a/../b//c..d./.e",
            "<open_without_close --x",
        ] {
            let joined: String = value_parts(value)
                .into_iter()
                .map(|part| match part {
                    ValuePart::Space(text) | ValuePart::Piece(text) | ValuePart::Keep(text) => text,
                })
                .collect();
            assert_eq!(joined, value);
        }
    }

    #[test]
    fn word_tokens_keep_identifiers_in_one_group_with_internal_break_points() {
        let tokens = word_tokens("authorization_code, refresh_token, urn:ietf:params");
        assert_eq!(tokens.len(), 5);
        assert!(matches!(tokens[1], Ok(" ")));
        let Err(ref refresh) = tokens[2] else {
            panic!("expected word token");
        };
        assert_eq!(
            refresh,
            &[ValuePart::Piece("refresh_"), ValuePart::Piece("token,")]
        );
        let Err(ref urn) = tokens[4] else {
            panic!("expected word token");
        };
        assert_eq!(
            urn,
            &[
                ValuePart::Piece("urn:"),
                ValuePart::Piece("ietf:"),
                ValuePart::Piece("params")
            ]
        );
    }
}
