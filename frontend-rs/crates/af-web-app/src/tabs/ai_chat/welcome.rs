//! Empty-conversation welcome screen: brand mark, time-of-day greeting,
//! centered composer, diagnostic suggestion cards, and provider setup/member help.
use super::composer::{ComposerBox, DIAGNOSTIC_PROMPTS};
use super::state::ChatState;
use super::transcript::FailureCallout;
use super::{member_chat_help, valid_model};
use crate::state::{AppContext, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;

const SUGGESTION_META: [(IconName, &str); 4] = [
    (IconName::Cpu, "AiChat.promptCpuDesc"),
    (IconName::Server, "AiChat.promptUnitsDesc"),
    (IconName::HardDrive, "AiChat.promptStorageDesc"),
    (IconName::ShieldAlert, "AiChat.promptSecurityDesc"),
];

/// Splits a localized welcome lede template around its `{server}` placeholder
/// so the host name can be rendered with emphasis without extra catalog keys.
pub(crate) fn split_welcome_lede(template: &str) -> Option<(&str, &str)> {
    template.split_once("{server}")
}

/// Time-of-day welcome greeting. Exhaustive matches keep every catalog key a
/// literal checked by static scans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Greeting {
    Morning,
    Afternoon,
    Evening,
    Fallback,
}

impl Greeting {
    pub(crate) fn for_hour(hour: u32, has_name: bool) -> Self {
        if !has_name {
            return Self::Fallback;
        }
        match hour {
            5..=11 => Self::Morning,
            12..=17 => Self::Afternoon,
            _ => Self::Evening,
        }
    }

    fn label(self, context: AppContext, name: Option<&str>) -> String {
        match (self, name) {
            (Self::Morning, Some(name)) => {
                tt_with(context, "AiChat.greetingMorning", &[("name", name)])
            }
            (Self::Afternoon, Some(name)) => {
                tt_with(context, "AiChat.greetingAfternoon", &[("name", name)])
            }
            (Self::Evening, Some(name)) => {
                tt_with(context, "AiChat.greetingEvening", &[("name", name)])
            }
            (Self::Fallback, _) | (Self::Morning | Self::Afternoon | Self::Evening, None) => {
                tt(context, "AiChat.greetingFallback")
            }
        }
    }
}

/// Extracts a human display name from the signed-in user payload, preferring
/// explicit display names before falling back to `username`.
pub(crate) fn user_display_name(user: Option<&Value>) -> Option<String> {
    let user = user?;
    for key in ["displayName", "display_name", "name", "username"] {
        if let Some(value) = user.get(key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// The welcome lede for the active user's role and write access. Non-admins
/// and read-only/blocked peers do not attach live telemetry or propose
/// changes for approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WelcomeLede {
    Admin,
    ReadOnly,
    Member,
}

impl WelcomeLede {
    pub(crate) fn resolve(is_admin: bool, can_write_settings: bool) -> Self {
        if !is_admin {
            Self::Member
        } else if !can_write_settings {
            Self::ReadOnly
        } else {
            Self::Admin
        }
    }

    /// The localized template, `{server}` placeholder included.
    fn label(self, context: AppContext) -> String {
        match self {
            Self::Admin => tt(context, "AiChat.welcomeLede"),
            Self::ReadOnly => tt(context, "AiChat.welcomeLedeReadOnly"),
            Self::Member => tt(context, "AiChat.welcomeLedeMember"),
        }
    }
}

/// Whether the welcome status line mentions approval gating: only when the
/// user is an admin with writable Settings on the active server.
pub(crate) fn shows_approval_status_line(is_admin: bool, can_write_settings: bool) -> bool {
    is_admin && can_write_settings
}

/// Which copy the non-admin welcome panel shows. When no selectable provider
/// exists, name the cause and next step; when providers are available but none
/// is chosen yet, prompt the member to pick one and explain the server policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemberPanel {
    NoProvider,
    /// Carries the server-policy help key from [`member_chat_help`].
    ChooseProvider(&'static str),
}

impl MemberPanel {
    pub(crate) fn new(has_available_providers: bool, settings_data: &Value) -> Self {
        if has_available_providers {
            Self::ChooseProvider(member_chat_help(settings_data))
        } else {
            Self::NoProvider
        }
    }

    fn title(self, context: AppContext) -> String {
        match self {
            Self::NoProvider => tt(context, "AiChat.memberNoProviderTitle"),
            Self::ChooseProvider(_) => tt(context, "AiChat.memberChooseProviderTitle"),
        }
    }

    fn body(self, context: AppContext) -> String {
        match self {
            Self::NoProvider => tt(context, "AiChat.memberNoProviderBody"),
            Self::ChooseProvider(help_key) => tt(context, help_key),
        }
    }

    fn hint(self, context: AppContext) -> Option<String> {
        match self {
            Self::NoProvider => None,
            Self::ChooseProvider(_) => Some(tt(context, "AiChat.memberChooseProviderHint")),
        }
    }
}

/// Whether the centered welcome composer should render: kept visible when a
/// provider is ready, while the provider catalog is still loading (no layout
/// jump), or whenever Settings is not writable (read-only/revoked peer keeps
/// the draft visible with a disabled Send button). Omitted only once the
/// catalog has loaded with writable Settings and no ready provider.
pub(crate) fn should_show_welcome_composer(
    provider_ready: bool,
    can_write_settings: bool,
    catalog_loaded: bool,
) -> bool {
    provider_ready || !catalog_loaded || !can_write_settings
}

/// Whether the welcome setup card (admin) or member help panel (non-admin)
/// should render: only when the catalog has loaded, Settings is writable, and
/// no provider is ready. On a read-only peer neither appears because the page
/// notice already explains the block.
pub(crate) fn should_show_welcome_provider_panel(
    provider_ready: bool,
    can_write_settings: bool,
    catalog_loaded: bool,
) -> bool {
    !provider_ready && can_write_settings && catalog_loaded
}

pub(crate) fn local_hour_from_ms(now_ms: f64) -> u32 {
    #[cfg(target_arch = "wasm32")]
    {
        let date = if now_ms.is_finite() && now_ms > 0.0 {
            js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now_ms))
        } else {
            js_sys::Date::new_0()
        };
        date.get_hours()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = now_ms;
        12
    }
}

#[component]
pub(crate) fn Welcome(
    state: ChatState,
    #[prop(optional)] textarea_ref: NodeRef<leptos::html::Textarea>,
    #[prop(optional)] title_ref: NodeRef<leptos::html::H2>,
) -> impl IntoView {
    let context = state.context;
    let ChatState {
        settings,
        catalog_loaded,
        input,
        busy,
        failure,
        model,
        provider_ready,
        available_providers,
        now,
        send,
        configure_provider,
        ..
    } = state;

    let server_name = Memo::new(move |_| {
        context
            .active_server_name()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| tt(context, "PeerSwitch.thisServer"))
    });

    let greeting = move || {
        let name = context.user.with(|user| user_display_name(user.as_ref()));
        let hour = local_hour_from_ms(now.get());
        Greeting::for_hour(hour, name.is_some()).label(context, name.as_deref())
    };

    let member_panel = move || {
        let has_available = !available_providers.with(Vec::is_empty);
        settings
            .data
            .with(|data| MemberPanel::new(has_available, data))
    };

    view! {
        <div class="af-v2-welcome">
            <div class="af-v2-mark af-v2-mark--lg af-v2-welcome-mark" aria-hidden="true">
                <Icon name=IconName::Sparkles />
            </div>
            <h2 node_ref=title_ref class="af-v2-welcome-title" tabindex="-1">
                {greeting}
            </h2>
            <p class="af-v2-welcome-lede">
                {move || {
                    let server = server_name.get();
                    let template = WelcomeLede::resolve(
                        context.is_admin(),
                        context.can_write_area(PeerArea::Settings),
                    )
                    .label(context);
                    if let Some((prefix, suffix)) = split_welcome_lede(&template) {
                        let prefix = prefix.to_string();
                        let suffix = suffix.to_string();
                        view! {
                            {prefix}
                            <b class="af-v2-welcome-host">{server}</b>
                            {suffix}
                        }
                        .into_any()
                    } else {
                        view! { {template} }.into_any()
                    }
                }}
            </p>
            <Show when=move || {
                should_show_welcome_composer(
                    provider_ready.get(),
                    context.can_write_area(PeerArea::Settings),
                    catalog_loaded.get(),
                )
            }>
                <div class="af-v2-welcome-composer">
                    <ComposerBox state=state centered=true textarea_ref=textarea_ref />
                </div>
            </Show>
            <Show when=move || failure.with(Option::is_some)>
                <div class="af-v2-welcome-failure">
                    <FailureCallout state=state />
                </div>
            </Show>
            <Show when=move || provider_ready.get()>
                <div class="af-v2-sugg">
                    {DIAGNOSTIC_PROMPTS
                        .into_iter()
                        .zip(SUGGESTION_META)
                        .map(|((title_key, prompt_key), (icon, desc_key))| {
                            view! {
                                <button
                                    type="button"
                                    class="af-v2-card af-v2-sugg-card"
                                    disabled=move || {
                                        busy.get()
                                            || !provider_ready.get()
                                            || !valid_model(&model.get())
                                    }
                                    title=move || {
                                        if let Some(reason) =
                                            context.area_block_reason(PeerArea::Settings, true)
                                        {
                                            reason
                                        } else if provider_ready.get() && !valid_model(&model.get())
                                        {
                                            tt(context, "AiChat.sendNeedsModel")
                                        } else {
                                            String::new()
                                        }
                                    }
                                    on:click=move |_| {
                                        input.set(tt(context, prompt_key));
                                        send.run(());
                                    }
                                >
                                    <span class="af-v2-sugg-icon" aria-hidden="true">
                                        <Icon name=icon />
                                    </span>
                                    <span class="af-v2-sugg-copy">
                                        <span class="af-v2-sugg-title">
                                            {move || tt(context, title_key)}
                                        </span>
                                        <span class="af-v2-sugg-desc">
                                            {move || tt(context, desc_key)}
                                        </span>
                                    </span>
                                    <Icon name=IconName::ArrowRight class="af-v2-sugg-arrow" />
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </Show>
            <Show when=move || {
                should_show_welcome_provider_panel(
                    provider_ready.get(),
                    context.can_write_area(PeerArea::Settings),
                    catalog_loaded.get(),
                )
            }>
                <Show
                    when=move || context.is_admin()
                    fallback=move || {
                        view! {
                            <div class="af-v2-panel af-v2-member-help">
                                <div class="af-v2-setup-copy">
                                    <h3>{move || member_panel().title(context)}</h3>
                                    <p>{move || member_panel().body(context)}</p>
                                    {move || {
                                        member_panel().hint(context).map(|hint| view! { <p>{hint}</p> })
                                    }}
                                </div>
                            </div>
                        }
                    }
                >
                    <div class="af-v2-panel af-v2-setup-card">
                        <div class="af-v2-setup-copy">
                            <h3>{move || tt(context, "AiChat.connectProviderTitle")}</h3>
                            <p>{move || tt(context, "AiChat.chooseProvider")}</p>
                        </div>
                        <button
                            type="button"
                            class="af-v2-btn-primary"
                            on:click=move |_| configure_provider.run(String::new())
                        >
                            {move || tt(context, "AiChat.setupProvider")}
                            <Icon name=IconName::ArrowRight />
                        </button>
                    </div>
                </Show>
            </Show>
            <div class="af-v2-ctxline">
                <span>
                    <Icon name=IconName::Server />
                    {move || server_name.get()}
                </span>
                <Show when=move || {
                    shows_approval_status_line(
                        context.is_admin(),
                        context.can_write_area(PeerArea::Settings),
                    )
                }>
                    <span>
                        <Icon name=IconName::ShieldCheck />
                        {move || tt(context, "AiChat.changesNeedApproval")}
                    </span>
                </Show>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn greeting_covers_morning_afternoon_evening_and_missing_name() {
        for hour in 0..=23 {
            assert_eq!(Greeting::for_hour(hour, false), Greeting::Fallback);
        }
        for hour in 5..=11 {
            assert_eq!(
                Greeting::for_hour(hour, true),
                Greeting::Morning,
                "hour={hour}"
            );
        }
        for hour in 12..=17 {
            assert_eq!(
                Greeting::for_hour(hour, true),
                Greeting::Afternoon,
                "hour={hour}"
            );
        }
        for hour in (0..=4).chain(18..=23) {
            assert_eq!(
                Greeting::for_hour(hour, true),
                Greeting::Evening,
                "hour={hour}"
            );
        }
    }

    #[test]
    fn user_display_name_prefers_display_name_then_username_and_skips_blank() {
        assert_eq!(user_display_name(None), None);
        assert_eq!(user_display_name(Some(&json!({}))), None);
        assert_eq!(user_display_name(Some(&json!({"username": "  "}))), None);
        assert_eq!(
            user_display_name(Some(&json!({"username": "betheenvy"}))).as_deref(),
            Some("betheenvy")
        );
        assert_eq!(
            user_display_name(Some(&json!({
                "displayName": "Alex Rivera",
                "username": "arivera"
            })))
            .as_deref(),
            Some("Alex Rivera")
        );
        assert_eq!(
            user_display_name(Some(&json!({
                "displayName": " ",
                "name": "Operator",
                "username": "op"
            })))
            .as_deref(),
            Some("Operator")
        );
    }

    #[test]
    fn split_welcome_lede_isolates_server_placeholder_and_handles_missing_token() {
        assert_eq!(
            split_welcome_lede("Ask about health on {server}. FlowAI reads live telemetry."),
            Some(("Ask about health on ", ". FlowAI reads live telemetry."))
        );
        assert_eq!(
            split_welcome_lede("询问 {server} 的运行状态。"),
            Some(("询问 ", " 的运行状态。"))
        );
        assert_eq!(split_welcome_lede("Plain text without placeholder"), None);
    }

    #[test]
    fn welcome_lede_and_status_line_omit_approval_promises_for_members_and_readonly_peers() {
        assert_eq!(WelcomeLede::resolve(true, true), WelcomeLede::Admin);
        assert_eq!(WelcomeLede::resolve(true, false), WelcomeLede::ReadOnly);
        assert_eq!(WelcomeLede::resolve(false, true), WelcomeLede::Member);
        assert_eq!(WelcomeLede::resolve(false, false), WelcomeLede::Member);

        assert!(shows_approval_status_line(true, true));
        assert!(!shows_approval_status_line(true, false));
        assert!(!shows_approval_status_line(false, true));
        assert!(!shows_approval_status_line(false, false));
    }

    #[test]
    fn member_panel_names_missing_provider_or_prompts_selection() {
        let local_only = json!({"permittedAiProviders": ["ollama"]});
        let with_cloud = json!({"permittedAiProviders": ["ollama", "gemini"]});
        let legacy = json!({});

        for settings in [&local_only, &with_cloud, &legacy] {
            assert_eq!(MemberPanel::new(false, settings), MemberPanel::NoProvider);
        }

        assert_eq!(
            MemberPanel::new(true, &local_only),
            MemberPanel::ChooseProvider("AiChat.memberLocal")
        );
        assert_eq!(
            MemberPanel::new(true, &with_cloud),
            MemberPanel::ChooseProvider("AiChat.memberCloud")
        );
        assert_eq!(
            MemberPanel::new(true, &legacy),
            MemberPanel::ChooseProvider("AiChat.memberChat")
        );
    }

    #[test]
    fn welcome_composer_and_provider_panel_cover_all_provider_write_and_load_states() {
        // Exhaustive truth table: (provider_ready, can_write_settings, catalog_loaded) -> show_composer.
        let cases = [
            // Still loading catalog -> always keep composer, never show setup/member panel.
            (false, false, false, true),
            (false, true, false, true),
            (true, false, false, true),
            (true, true, false, true),
            // Loaded with read-only Settings -> keep composer (disabled Send), hide setup/member panel.
            (false, false, true, true),
            (true, false, true, true),
            // Loaded with writable Settings and ready provider -> show composer, hide setup/member panel.
            (true, true, true, true),
            // Loaded with writable Settings and no ready provider -> hide composer, show setup/member panel.
            (false, true, true, false),
        ];
        for (provider_ready, can_write, catalog_loaded, expected_composer) in cases {
            assert_eq!(
                should_show_welcome_composer(provider_ready, can_write, catalog_loaded),
                expected_composer,
                "composer gate for provider_ready={provider_ready}, can_write={can_write}, catalog_loaded={catalog_loaded}"
            );
            assert_eq!(
                should_show_welcome_provider_panel(provider_ready, can_write, catalog_loaded),
                !expected_composer,
                "provider panel gate for provider_ready={provider_ready}, can_write={can_write}, catalog_loaded={catalog_loaded}"
            );
        }
    }

    #[test]
    fn local_hour_from_ms_uses_noon_fallback_on_non_wasm_hosts() {
        assert_eq!(local_hour_from_ms(0.0), 12);
        assert_eq!(local_hour_from_ms(f64::NAN), 12);
        assert_eq!(local_hour_from_ms(1_796_320_000_000.0), 12);
    }
}
