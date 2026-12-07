//! Settings → General: the server-wide defaults, and links to settings that
//! live beside the feature they configure.
use super::*;
use crate::tabs::network::valid_domain;
use af_web_ui::{Icon, IconName};

/// Offered as suggestions; any IANA zone can still be typed.
const TIME_ZONES: [&str; 36] = [
    "UTC",
    "Africa/Cairo",
    "Africa/Johannesburg",
    "Africa/Lagos",
    "America/Anchorage",
    "America/Argentina/Buenos_Aires",
    "America/Chicago",
    "America/Denver",
    "America/Halifax",
    "America/Los_Angeles",
    "America/Mexico_City",
    "America/New_York",
    "America/Phoenix",
    "America/Sao_Paulo",
    "America/Toronto",
    "America/Vancouver",
    "Asia/Dubai",
    "Asia/Hong_Kong",
    "Asia/Kolkata",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Tokyo",
    "Australia/Perth",
    "Australia/Sydney",
    "Europe/Amsterdam",
    "Europe/Berlin",
    "Europe/Copenhagen",
    "Europe/Helsinki",
    "Europe/London",
    "Europe/Madrid",
    "Europe/Moscow",
    "Europe/Paris",
    "Europe/Stockholm",
    "Europe/Zurich",
    "Pacific/Auckland",
    "Pacific/Honolulu",
];

/// The stored form of a typed base domain: trimmed, lower case and without a
/// wildcard prefix. Empty clears it; `None` is not a domain.
pub(super) fn normalize_base_domain(input: &str) -> Option<String> {
    let domain = input.trim().trim_start_matches("*.").to_lowercase();
    (domain.is_empty() || valid_domain(&domain)).then_some(domain)
}

/// Whether a General field the browser can check holds an edit the save would
/// reject. A stored value that was not edited never holds other edits hostage.
pub(super) fn general_blocks_save<'a>(
    value: &Value,
    mut dirty: impl Iterator<Item = &'a str>,
) -> bool {
    dirty.any(|field| match field {
        "/timezone" => !valid_time_zone(&text(value, "timezone")),
        "/baseDomain" => normalize_base_domain(&text(value, "baseDomain")).is_none(),
        _ => false,
    })
}

/// What keeps the shared Settings draft from being saved. General, FlowAI and
/// the Updates release channel all submit that one draft, so their Save buttons
/// share this answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DraftBlock {
    Timezone,
    BaseDomain,
    ModelRequired,
    ModelMismatch,
    EndpointRebind,
}

impl DraftBlock {
    /// The label key of the subtab that holds the field.
    fn subtab_key(self) -> &'static str {
        match self {
            Self::Timezone | Self::BaseDomain => "Settings.general",
            Self::ModelRequired | Self::ModelMismatch | Self::EndpointRebind => "FlowAI",
        }
    }

    fn reason_key(self) -> &'static str {
        match self {
            Self::Timezone => "Settings.timezoneInvalid",
            Self::BaseDomain => "Enter a base domain without a scheme, port or path",
            Self::ModelRequired => "Enter a model identifier",
            Self::ModelMismatch => "FlowAISettings.fixModel",
            Self::EndpointRebind => "FlowAISettings.endpointGuardRequired",
        }
    }
}

/// The first edit the shared save would turn down, in subtab order.
pub(super) fn draft_block(draft: &FormDraft<Value>) -> Option<DraftBlock> {
    let value = draft.value().unwrap_or(Value::Null);
    let dirty = |field: &str| draft.dirty_fields().any(|edited| edited == field);
    if general_blocks_save(&value, std::iter::once("/timezone").filter(|f| dirty(f))) {
        Some(DraftBlock::Timezone)
    } else if general_blocks_save(&value, std::iter::once("/baseDomain").filter(|f| dirty(f))) {
        Some(DraftBlock::BaseDomain)
    } else if edited_model_is_invalid(&value, draft.dirty_fields()) {
        Some(DraftBlock::ModelRequired)
    } else if blocks_save(&value, draft.dirty_fields()) {
        Some(DraftBlock::ModelMismatch)
    } else if anthropic_rebind_required(draft.baseline(), &value) {
        Some(DraftBlock::EndpointRebind)
    } else {
        None
    }
}

/// A Save button's `title`: why the viewer may not write, else what is invalid
/// and on which subtab.
pub(super) fn save_title(context: crate::state::AppContext, block: Option<DraftBlock>) -> String {
    context
        .area_block_reason(PeerArea::Settings, true)
        .or_else(|| {
            block.map(|block| {
                tt_with(
                    context,
                    "Settings.saveBlocked",
                    &[
                        ("tab", &tt(context, block.subtab_key())),
                        ("reason", &tt(context, block.reason_key())),
                    ],
                )
            })
        })
        .unwrap_or_default()
}

/// Whether the timezone field should show its error: an unknown zone, or an
/// edit that emptied it.
fn timezone_field_invalid(zone: &str, edited: bool) -> bool {
    (edited || !zone.is_empty()) && !valid_time_zone(zone)
}

/// Whether the browser's time-zone database knows `zone`.
pub(super) fn valid_time_zone(zone: &str) -> bool {
    if zone.is_empty() || zone.trim() != zone {
        return false;
    }
    #[cfg(target_arch = "wasm32")]
    {
        // `Intl.DateTimeFormat` throws for an unknown zone; construct it
        // through `Reflect` so the throw is returned instead of unwinding.
        let constructor = js_sys::Reflect::get(&js_sys::global(), &"Intl".into())
            .and_then(|intl| js_sys::Reflect::get(&intl, &"DateTimeFormat".into()))
            .ok()
            .and_then(|value| value.dyn_into::<js_sys::Function>().ok());
        let Some(constructor) = constructor else {
            return true;
        };
        let options = js_sys::Object::new();
        if js_sys::Reflect::set(&options, &"timeZone".into(), &zone.into()).is_err() {
            return true;
        }
        js_sys::Reflect::construct(&constructor, &js_sys::Array::of2(&"en".into(), &options))
            .is_ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        true
    }
}

#[component]
pub(super) fn GeneralSettings(
    draft: JsonDraft,
    busy: RwSignal<bool>,
    on_save: Callback<()>,
    /// Settings have been read, so the fields show real values.
    #[prop(into)]
    ready: Signal<bool>,
) -> impl IntoView {
    let context = app();
    let field = move |name: &'static str| Signal::derive(move || text(&draft_value(draft), name));
    let change = move |name: &'static str| {
        Callback::new(move |value: String| edit(draft, name, json!(value)))
    };
    let zone_dirty = Memo::new(move |_| {
        draft.with(|d| d.dirty_fields().any(|field| field == "/timezone"))
    });
    let invalid_zone = Memo::new(move |_| {
        let zone = text(&draft_value(draft), "timezone");
        timezone_field_invalid(&zone, zone_dirty.get())
    });
    let domain_dirty = Memo::new(move |_| {
        draft.with(|d| d.dirty_fields().any(|field| field == "/baseDomain"))
    });
    let invalid_domain = Memo::new(move |_| {
        normalize_base_domain(&text(&draft_value(draft), "baseDomain")).is_none()
    });
    let block = Memo::new(move |_| draft.with(draft_block));
    view! {
        <Show when=move || !context.is_admin()>
            <SettingsCallout tone="accent" class="af-notice af-notice-info">
                {move || tt(context, "Settings.nonAdminSettings")}
            </SettingsCallout>
        </Show>
        <Show when=move || ready.get()>
            <SettingsGroup title="Settings.serverSection" panel=false>
                <div class="af-v2-panel af-set-list">
                    <fieldset
                        class="min-w-0 af-set-fieldset"
                        disabled=move || {
                            !context.is_admin() || !context.can_write_area(PeerArea::Settings)
                        }
                    >
                        <SelectRow
                            title="Settings.serverLanguage"
                            hint="Settings.serverLanguageHint"
                            id="settings-server-language"
                            value=field("language")
                            on_change=change("language")
                        >
                            {LANGUAGES
                                .into_iter()
                                .map(|(id, name)| view! { <option value=id>{name}</option> })
                                .collect_view()}
                        </SelectRow>
                        <SettingRow
                            title="Settings.timezone"
                            hint="Settings.timezoneHint"
                            title_id="settings-timezone-label"
                            hint_id="settings-timezone-desc"
                        >
                            <input
                                id="settings-timezone"
                                class="af-input af-v2-input"
                                list="settings-timezones"
                                placeholder="Europe/Berlin"
                                autocomplete="off"
                                spellcheck="false"
                                aria-labelledby="settings-timezone-label"
                                aria-describedby=move || {
                                    if invalid_zone.get() {
                                        "settings-timezone-desc settings-timezone-error"
                                    } else {
                                        "settings-timezone-desc"
                                    }
                                }
                                aria-invalid=move || invalid_zone.get().to_string()
                                prop:value=move || text(&draft_value(draft), "timezone")
                                on:input=move |event| {
                                    edit(draft, "timezone", json!(event_target_value(&event)))
                                }
                            />
                            <datalist id="settings-timezones">
                                {TIME_ZONES
                                    .into_iter()
                                    .map(|zone| view! { <option value=zone></option> })
                                    .collect_view()}
                            </datalist>
                            <Show when=move || invalid_zone.get()>
                                <p
                                    id="settings-timezone-error"
                                    role="status"
                                    class="af-v2-hint af-set-field-err"
                                    data-tone="bad"
                                >
                                    <Icon
                                        name=IconName::CircleAlert
                                        class="af-set-inline-icon"
                                    />
                                    <span>
                                        {move || {
                                            let empty = text(&draft_value(draft), "timezone")
                                                .is_empty();
                                            let base = tt(
                                                context,
                                                if empty {
                                                    "Settings.timezoneInvalid"
                                                } else {
                                                    "Settings.timezoneUnknown"
                                                },
                                            );
                                            if zone_dirty.get() {
                                                base
                                            } else {
                                                format!(
                                                    "{base} {}",
                                                    tt(context, "Settings.storedValueUnchanged")
                                                )
                                            }
                                        }}
                                    </span>
                                </p>
                            </Show>
                        </SettingRow>
                        <SelectRow
                            title="Settings.defaultDashboard"
                            hint="Settings.defaultDashboardHint"
                            id="settings-default-dashboard"
                            value=field("defaultDashboard")
                            on_change=change("defaultDashboard")
                        >
                            {move || {
                                let admin = context.is_admin();
                                let stored = context
                                    .settings
                                    .with(|settings| text(settings, "defaultDashboard"));
                                let mut tabs = TabId::listed(admin).collect::<Vec<_>>();
                                // A stored destination that is no longer listed stays
                                // selectable until it is changed.
                                let current = TabId::from_key(&stored);
                                if current.key() == stored && !tabs.contains(&current) {
                                    tabs.push(current);
                                }
                                tabs.into_iter()
                                    .map(|tab| {
                                        view! {
                                            <option
                                                value=tab.key()
                                                selected=move || {
                                                    text(&draft_value(draft), "defaultDashboard")
                                                        == tab.key()
                                                }
                                            >
                                                {move || tab.localized_label(&context.locale.get())}
                                            </option>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </SelectRow>
                        <SettingRow
                            title="Settings.baseDomain"
                            hint="Settings.baseDomainHint"
                            title_id="settings-base-domain-label"
                            hint_id="settings-base-domain-desc"
                        >
                            <input
                                id="settings-base-domain"
                                class="af-input af-v2-input af-v2-input--mono"
                                aria-invalid=move || invalid_domain.get().to_string()
                                placeholder="example.com"
                                autocomplete="off"
                                spellcheck="false"
                                aria-labelledby="settings-base-domain-label"
                                aria-describedby=move || {
                                    if invalid_domain.get() {
                                        "settings-base-domain-desc settings-base-domain-error"
                                    } else {
                                        "settings-base-domain-desc"
                                    }
                                }
                                prop:value=move || text(&draft_value(draft), "baseDomain")
                                on:input=move |event| {
                                    edit(draft, "baseDomain", json!(event_target_value(&event)))
                                }
                            />
                            <Show when=move || invalid_domain.get()>
                                <p
                                    id="settings-base-domain-error"
                                    role="status"
                                    class="af-v2-hint af-set-field-err"
                                    data-tone="bad"
                                >
                                    <Icon
                                        name=IconName::CircleAlert
                                        class="af-set-inline-icon"
                                    />
                                    <span>
                                        {move || {
                                            let base = tt(
                                                context,
                                                "Enter a base domain without a scheme, port or path",
                                            );
                                            if domain_dirty.get() {
                                                base
                                            } else {
                                                format!(
                                                    "{base} {}",
                                                    tt(context, "Settings.storedValueUnchanged")
                                                )
                                            }
                                        }}
                                    </span>
                                </p>
                            </Show>
                        </SettingRow>
                    </fieldset>
                    <Show when=move || context.is_admin()>
                        <DraftButtons
                            draft
                            busy
                            on_save
                            label="Settings.saveSettings"
                            footer=true
                            disabled=Signal::derive(move || {
                                !context.can_write_area(PeerArea::Settings) || block.get().is_some()
                            })
                            title=Signal::derive(move || save_title(context, block.get()))
                        />
                    </Show>
                </div>
                <Show when=move || {
                    context.is_admin() && !context.can_write_area(PeerArea::Settings)
                }>
                    <SettingsCallout tone="warn" class="af-notice af-notice-warn">
                        {move || {
                            context
                                .area_block_reason(PeerArea::Settings, true)
                                .unwrap_or_default()
                        }}
                    </SettingsCallout>
                </Show>
            </SettingsGroup>
        </Show>
        <Show when=move || context.is_admin()>
            <SettingsGroup title="Settings.relatedSettings">
                <SettingRow
                    title="Settings.mcbrowserPolicy"
                    hint="Settings.mcbrowserPolicyHint"
                    switch_row=true
                >
                    <button
                        type="button"
                        class="af-btn af-v2-btn"
                        on:click=move |_| {
                            context.navigate_to_subtab(TabId::McBrowser, "policy")
                        }
                    >
                        <span>{move || tt(context, "Settings.openPolicy")}</span>
                        <Icon name=IconName::ChevronRight class="af-set-btn-icon" />
                    </button>
                </SettingRow>
            </SettingsGroup>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_domain_is_normalized_or_rejected() {
        for (input, expected) in [
            ("", Some("")),
            ("   ", Some("")),
            (" *.Media.Example.COM ", Some("media.example.com")),
            ("example.com", Some("example.com")),
            ("https://example.com", None),
            ("example.com:8443", None),
            ("example.com/path", None),
            ("localhost", None),
        ] {
            assert_eq!(
                normalize_base_domain(input).as_deref(),
                expected,
                "{input:?}"
            );
        }
    }

    #[test]
    fn only_an_edited_invalid_field_blocks_the_save() {
        let value = json!({"timezone": "", "baseDomain": "https://example.com"});
        assert!(general_blocks_save(&value, ["/timezone"].into_iter()));
        assert!(general_blocks_save(&value, ["/baseDomain"].into_iter()));
        assert!(!general_blocks_save(&value, ["/language"].into_iter()));
        let value = json!({"timezone": "UTC", "baseDomain": " *.Example.com "});
        assert!(!general_blocks_save(
            &value,
            ["/timezone", "/baseDomain"].into_iter()
        ));
    }

    fn draft_with(edits: &[(&str, Value)]) -> FormDraft<Value> {
        let mut draft = FormDraft::new(json!({
            "timezone": "Mars/Olympus",
            "baseDomain": "",
            "language": "en",
            "updateChannel": "stable",
            "aiProvider": "",
            "aiModel": "claude-sonnet-5-5",
            "anthropicApiKey": "****1234",
            "anthropicEndpoint": "",
        }));
        for (field, value) in edits {
            draft.edit(field, value.clone()).unwrap();
        }
        draft
    }

    #[test]
    fn one_predicate_covers_every_subtab_of_the_shared_draft() {
        // A stored value nobody edited never holds another subtab's save hostage.
        assert_eq!(draft_block(&draft_with(&[])), None);
        assert_eq!(
            draft_block(&draft_with(&[("updateChannel", json!("nightly"))])),
            None
        );
        for (field, value, expected) in [
            ("timezone", json!(""), DraftBlock::Timezone),
            ("baseDomain", json!("https://x.io"), DraftBlock::BaseDomain),
            ("aiModel", json!(""), DraftBlock::ModelRequired),
            ("aiProvider", json!("openai"), DraftBlock::ModelMismatch),
            (
                "anthropicEndpoint",
                json!("https://proxy.example.com"),
                DraftBlock::EndpointRebind,
            ),
        ] {
            // The edit blocks even when the save is for an unrelated channel change.
            let draft = draft_with(&[("updateChannel", json!("nightly")), (field, value)]);
            assert_eq!(draft_block(&draft), Some(expected), "{field}");
        }
        assert_eq!(DraftBlock::Timezone.subtab_key(), "Settings.general");
        assert_eq!(DraftBlock::ModelRequired.subtab_key(), "FlowAI");
    }

    #[test]
    fn an_emptied_timezone_shows_the_field_error() {
        assert!(timezone_field_invalid("", true));
        assert!(!timezone_field_invalid("", false));
        assert!(timezone_field_invalid(" UTC", false));
        assert!(!timezone_field_invalid("UTC", true));
    }

    #[test]
    fn time_zone_suggestions_are_unique() {
        let unique = TIME_ZONES
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), TIME_ZONES.len());
        assert!(!valid_time_zone(""));
        assert!(!valid_time_zone(" UTC"));
    }
}
