//! Settings → General: the server-wide defaults, and links to settings that
//! live beside the feature they configure.
use super::*;
use crate::tabs::network::valid_domain;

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
    let unknown_zone = Memo::new(move |_| {
        let zone = text(&draft_value(draft), "timezone");
        !zone.is_empty() && !valid_time_zone(&zone)
    });
    view! {
        <Show when=move || !context.is_admin()>
            <p role="status" class="af-notice af-notice-info text-sm">
                {move || tt(context, "Settings.nonAdminSettings")}
            </p>
        </Show>
        <Show when=move || ready.get()>
            <Section title=Signal::derive(move || tt(context, "Settings.serverSection"))>
                <fieldset
                    class="min-w-0"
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
                            class="af-input"
                            list="settings-timezones"
                            placeholder="Europe/Berlin"
                            autocomplete="off"
                            spellcheck="false"
                            aria-labelledby="settings-timezone-label"
                            aria-describedby="settings-timezone-desc"
                            aria-invalid=move || unknown_zone.get().to_string()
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
                        <Show when=move || unknown_zone.get()>
                            <p role="status" class="text-xs text-[var(--af-status-warn)] mt-1">
                                {move || tt(context, "Settings.timezoneUnknown")}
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
                            class="af-input"
                            placeholder="example.com"
                            autocomplete="off"
                            spellcheck="false"
                            aria-labelledby="settings-base-domain-label"
                            aria-describedby="settings-base-domain-desc"
                            prop:value=move || text(&draft_value(draft), "baseDomain")
                            on:input=move |event| {
                                edit(draft, "baseDomain", json!(event_target_value(&event)))
                            }
                        />
                    </SettingRow>
                </fieldset>
                <Show when=move || {
                    context.is_admin() && !context.can_write_area(PeerArea::Settings)
                }>
                    <p class="text-sm text-[var(--af-fg-muted)] mt-4">
                        {move || {
                            context.area_block_reason(PeerArea::Settings, true).unwrap_or_default()
                        }}
                    </p>
                </Show>
                <Show when=move || context.is_admin()>
                    <DraftButtons
                        draft
                        busy
                        on_save
                        label="Settings.saveSettings"
                        disabled=Signal::derive(move || {
                            !context.can_write_area(PeerArea::Settings)
                        })
                        title=Signal::derive(move || {
                            context.area_block_reason(PeerArea::Settings, true).unwrap_or_default()
                        })
                    />
                </Show>
            </Section>
        </Show>
        <Show when=move || context.is_admin()>
            <Section title=Signal::derive(move || tt(context, "Settings.relatedSettings"))>
                <SettingRow title="Settings.mcbrowserPolicy" hint="Settings.mcbrowserPolicyHint">
                    <button
                        type="button"
                        class="af-btn"
                        data-tone="accent"
                        on:click=move |_| {
                            context.navigate_to_subtab(TabId::McBrowser, "policy")
                        }
                    >
                        {move || tt(context, "Settings.openPolicy")}
                    </button>
                </SettingRow>
            </Section>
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
    fn time_zone_suggestions_are_unique() {
        let unique = TIME_ZONES
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), TIME_ZONES.len());
        assert!(!valid_time_zone(""));
        assert!(!valid_time_zone(" UTC"));
    }
}
