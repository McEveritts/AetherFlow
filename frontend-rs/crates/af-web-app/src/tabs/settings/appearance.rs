//! Settings → Appearance & device: preferences stored in this browser. Every
//! control applies immediately.
use super::*;

fn language_name(code: &str) -> &'static str {
    LANGUAGES
        .into_iter()
        .find(|(id, _)| *id == code)
        .map(|(_, name)| name)
        .unwrap_or_default()
}

#[component]
pub(super) fn AppearanceSettings() -> impl IntoView {
    let context = app();
    view! {
        <Section title=Signal::derive(move || tt(context, "SettingsAppearance.themeLanguage"))>
            <p class="text-sm text-[var(--af-fg-muted)] mb-2">
                {move || tt(context, "Settings.deviceImmediate")}
            </p>
            <SelectRow
                title="Settings.displayTheme"
                hint="SettingsAppearance.themeHint"
                id="settings-theme"
                value=context.theme
                on_change=Callback::new(move |value: String| context.set_theme(&value))
            >
                <option value="system">{move || tt(context, "Settings.themeSystem")}</option>
                <option value="dark">{move || tt(context, "Settings.themeDark")}</option>
                <option value="light">{move || tt(context, "Settings.themeLight")}</option>
            </SelectRow>
            <SelectRow
                title="Settings.language"
                hint="SettingsAppearance.languageHint"
                id="settings-device-language"
                value=Signal::derive(move || context.device_locale.get().unwrap_or_default())
                on_change=Callback::new(move |value: String| {
                    if value.is_empty() {
                        context.clear_device_locale();
                    } else {
                        context.set_locale(&value);
                    }
                })
            >
                <option value="">
                    {move || match context.server_default_locale.get() {
                        Some(code) => {
                            tt_with(
                                context,
                                "SettingsAppearance.serverDefault",
                                &[("language", language_name(&code))],
                            )
                        }
                        None => tt(context, "SettingsAppearance.serverDefaultUnknown"),
                    }}
                </option>
                {LANGUAGES
                    .into_iter()
                    .map(|(id, name)| view! { <option value=id>{name}</option> })
                    .collect_view()}
            </SelectRow>
        </Section>
        <Section>
            <div class="af-section-head">
                <h2>{move || tt(context, "SettingsAppearance.display")}</h2>
                <div class="flex flex-wrap items-center gap-x-4 gap-y-1">
                    <span
                        data-testid="settings-display-status"
                        class="af-tag tabular-nums"
                        class:af-tag-accent=move || context.is_high_refresh_active()
                    >
                        {move || {
                            let hz = context.detected_refresh_rate.get().to_string();
                            let key = if context.is_high_refresh_active() {
                                "Settings.displayStatusActive120"
                            } else {
                                "Settings.displayStatusStandard"
                            };
                            tt_with(context, key, &[("hz", &hz)])
                        }}
                    </span>
                    <span
                        data-testid="settings-input-status"
                        class="af-tag"
                        class:af-tag-accent=move || context.is_touch_mode_active()
                    >
                        {move || {
                            let key = if context.is_touch_mode_active() {
                                "Settings.inputStatusTouch"
                            } else {
                                "Settings.inputStatusFine"
                            };
                            tt(context, key)
                        }}
                    </span>
                </div>
            </div>
            <SelectRow
                title="Settings.highRefreshCadence"
                hint="Settings.highRefreshDescription"
                id="settings-high-refresh-mode"
                value=context.high_refresh_mode
                on_change=Callback::new(move |value: String| {
                    context.set_high_refresh_mode(&value);
                    context.haptic(6);
                })
            >
                <option value="auto">
                    {move || {
                        let hz = context.detected_refresh_rate.get().to_string();
                        tt_with(context, "Settings.highRefreshAuto", &[("hz", &hz)])
                    }}
                </option>
                <option value="standard">{move || tt(context, "Settings.highRefresh60")}</option>
                <option value="120hz">{move || tt(context, "Settings.highRefresh120")}</option>
            </SelectRow>
            <SelectRow
                title="Settings.touchMode"
                hint="Settings.touchModeDescription"
                id="settings-touch-mode"
                value=context.touch_mode
                on_change=Callback::new(move |value: String| {
                    context.set_touch_mode(&value);
                    context.haptic(6);
                })
            >
                <option value="auto">
                    {move || {
                        let key = if context.detected_touch_device.get() {
                            "Settings.touchModeAutoTouch"
                        } else {
                            "Settings.touchModeAutoFine"
                        };
                        tt(context, key)
                    }}
                </option>
                <option value="on">{move || tt(context, "Settings.touchModeOn")}</option>
                <option value="off">{move || tt(context, "Settings.touchModeOff")}</option>
            </SelectRow>
        </Section>
        <Section title=Signal::derive(move || tt(context, "SettingsAppearance.motionFeedback"))>
            <SwitchRow
                title="Settings.reducedMotion"
                hint="SettingsAppearance.reducedMotionHint"
                input_id="settings-reduced-motion"
                checked=context.reduced_motion
                on_toggle=Callback::new(move |value| context.set_reduced_motion(value))
            />
            <Show when=move || context.effective_reduced_motion()>
                <p
                    role="status"
                    data-testid="settings-reduced-motion-hint"
                    class="af-notice af-notice-warn text-xs"
                >
                    {move || tt(context, "Settings.reducedMotionActiveHint")}
                </p>
            </Show>
            <SwitchRow
                title="Settings.hapticFeedback"
                hint="SettingsAppearance.hapticHint"
                checked=context.haptic_feedback
                on_toggle=Callback::new(move |value| context.set_haptic_feedback(value))
            />
        </Section>
        <Section title=Signal::derive(move || tt(context, "SettingsAppearance.layout"))>
            <SwitchRow
                title="Settings.pinSidebar"
                hint="SettingsAppearance.pinSidebarHint"
                checked=context.sidebar_pinned
                on_toggle=Callback::new(move |value| context.set_sidebar_pinned(value))
            />
            <SwitchRow
                title="Immersive dashboard layout"
                hint="SettingsAppearance.immersiveHint"
                checked=context.immersive_overview
                on_toggle=Callback::new(move |value| context.set_immersive_overview(value))
            />
            <SwitchRow
                title="Show GPU telemetry"
                hint="SettingsAppearance.gpuHint"
                checked=context.show_gpu
                on_toggle=Callback::new(move |value| context.set_show_gpu(value))
            />
            <SwitchRow
                title="Show transfer history"
                hint="SettingsAppearance.transferHistoryHint"
                checked=context.show_transfer_history
                on_toggle=Callback::new(move |value| context.set_show_transfer_history(value))
            />
        </Section>
    }
}
