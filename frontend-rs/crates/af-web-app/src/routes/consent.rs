use crate::{
    shell::PublicRouteToolbar,
    state::{app, current_path, navigate, query_param},
    unreachable::ServerUnreachable,
};
use af_web_core::{
    api::{json_body, ApiClient},
    models::api_session::{ConsentRedirect, ConsentRequest},
    navigation::safe_oidc_redirect,
};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsentDecision {
    DenyLocally,
    RequireLogin,
    Submit,
}

fn consent_decision(authenticated: bool, approved: bool) -> ConsentDecision {
    match (authenticated, approved) {
        (false, false) => ConsentDecision::DenyLocally,
        (false, true) => ConsentDecision::RequireLogin,
        (true, _) => ConsentDecision::Submit,
    }
}

fn invalid_request_reason(request: &ConsentRequest) -> Option<&'static str> {
    if request.client_id.trim().is_empty() {
        Some("Consent.missingClient")
    } else if request.response_type != "code" {
        Some("Consent.codeFlow")
    } else if !safe_oidc_redirect(&request.redirect_uri) {
        Some("Consent.invalidCallback")
    } else {
        None
    }
}

#[component]
pub fn ConsentPage() -> impl IntoView {
    let context = app();
    let param = |key: &str| query_param(key).unwrap_or_default();
    let request = ConsentRequest {
        client_id: param("client_id"),
        redirect_uri: param("redirect_uri"),
        response_type: param("response_type"),
        scope: query_param("scope").unwrap_or_else(|| "openid profile email".into()),
        state: param("state"),
        nonce: param("nonce"),
        code_challenge: param("code_challenge"),
        code_challenge_method: param("code_challenge_method"),
        approved: false,
    };
    let problem = RwSignal::new(invalid_request_reason(&request));
    let request = StoredValue::new(request);
    view! {
        <main id="main-content" tabindex="-1" class="af-public-route min-h-screen px-5 py-12 grid place-items-center">
            <PublicRouteToolbar/>
            <div class="w-full max-w-xl min-w-0 space-y-6">
                <p class="text-indigo-300 text-xs tracking-widest uppercase">
                    {move || context.t("Consent.subtitle")}
                </p>
                {move || match problem.get() {
                    Some("Consent.deniedUnverified") => view! {
                        <h1 class="text-2xl font-semibold">{move || context.t("Consent.deniedTitle")}</h1>
                        <p role="status">{move || context.t("Consent.deniedUnverified")}</p>
                        <a href="/login" class="af-btn inline-block">{move || context.t("Routes.signIn")}</a>
                    }.into_any(),
                    Some(reason) => view! {
                        <h1 class="text-2xl font-semibold">{move || context.t("Consent.invalidTitle")}</h1>
                        <p role="alert" class="text-rose-300">{move || context.t(reason)}</p>
                        <p class="text-sm text-slate-400">{move || context.t("Consent.restart")}</p>
                    }.into_any(),
                    None => view! { <ConsentDetails request problem/> }.into_any(),
                }}
                <a href="/" class="af-btn inline-block" data-tone="accent">{move || context.t("Consent.return")}</a>
            </div>
        </main>
    }
}

#[component]
fn ConsentDetails(
    request: StoredValue<ConsentRequest>,
    problem: RwSignal<Option<&'static str>>,
) -> impl IntoView {
    let context = app();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let scopes = request.with_value(|r| {
        r.scope
            .split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>()
    });
    let critical = scopes.iter().any(|s| {
        matches!(
            s.as_str(),
            "system:reboot" | "system:write" | "system:auth" | "system:shutdown" | "admin"
        )
    });
    let consent = move |approved: bool| {
        if busy.get_untracked()
            || problem.get_untracked().is_some()
            || context.auth_loading.get_untracked()
        {
            return;
        }
        let decision = consent_decision(context.user.with_untracked(Option::is_some), approved);
        if decision == ConsentDecision::DenyLocally {
            // Only the authenticated server can verify the registered callback.
            // Denying an unverified request never constructs a callback URL.
            problem.set(Some("Consent.deniedUnverified"));
            return;
        }
        if decision == ConsentDecision::RequireLogin {
            navigate(&format!(
                "/login?returnTo={}",
                js_sys::encode_uri_component(&current_path())
            ));
            return;
        }
        busy.set(true);
        error.set(String::new());
        let body = json_body(&ConsentRequest {
            approved,
            ..request.get_value()
        });
        spawn_local(async move {
            match ApiClient
                .post_typed::<ConsentRedirect>("/api/v1/auth/oidc/consent", Some(&body))
                .await
            {
                Ok(data) => {
                    if let Some(target) = data.target() {
                        if safe_oidc_redirect(target) {
                            navigate(target);
                        } else {
                            error.set("Consent.unsafeRedirect".into());
                        }
                    } else {
                        error.set("Consent.missingDestination".into());
                    }
                }
                Err(e)
                    if e.status == 400
                        && matches!(
                            e.message.as_str(),
                            "invalid_client_or_redirect_uri"
                                | "invalid_request"
                                | "unsupported_response_type"
                        ) =>
                {
                    problem.set(Some("Consent.rejectedRequest"));
                }
                Err(e) => error.set(e.message),
            }
            busy.set(false);
        });
    };
    view! {
        <header>
            <h1 class="text-2xl font-semibold">{move || context.t("Routes.consentHeading")}</h1>
            <p class="mt-3 text-slate-400">
                <strong class="text-indigo-200">
                    {request.with_value(|request| request.client_id.clone())}
                </strong>
                {move || context.t("Consent.requestingAccess")}
            </p>
        </header>
        {critical.then(|| view! {
            <div role="alert" class="af-notice af-notice-danger">
                <strong>{move || context.t("Consent.critical")}</strong>
                <p class="mt-1">{move || context.t("Consent.criticalDescription")}</p>
            </div>
        })}
        <af_web_ui::Section title=Signal::derive(move || context.t("Consent.scopes"))>
            <ul class="divide-y divide-[var(--af-rule-soft)]">
                {scopes.into_iter().map(|scope| {
                    let description = super::device::scope_description_key(&scope);
                    view! {
                        <li class="py-3 flex flex-col gap-1">
                            <span class="font-mono text-sm text-slate-100 break-all">{scope}</span>
                            {description.map(|key| view! {
                                <span class="text-xs text-slate-400">{move || context.t(key)}</span>
                            })}
                        </li>
                    }
                }).collect_view()}
            </ul>
            <label class="block text-xs text-slate-400 mt-5" for="oauth-redirect-uri">
                {move || context.t("Consent.redirect")}
            </label>
            <input
                id="oauth-redirect-uri" type="text"
                class="af-input w-full p-3 mt-2 text-sm" readonly=true
                value=request.with_value(|request| request.redirect_uri.clone())
            />
        </af_web_ui::Section>
        <Show when=move || !error.get().is_empty()>
            <p role="alert" class="af-notice af-notice-danger">{move || context.t(&error.get())}</p>
        </Show>
        <Show when=move || context.auth_loading.get()>
            <Show
                when=move || context.server_unreachable()
                fallback=move || view! {
                    <p role="status" class="text-sm text-slate-400">{move || context.t("Common.loading")}</p>
                }
            >
                <ServerUnreachable/>
            </Show>
        </Show>
        <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <button
                class="af-btn-primary px-5 py-3"
                disabled=move || context.auth_loading.get() || busy.get()
                on:click=move |_| consent(true)
            >
                {move || context.t("Consent.grant")}
            </button>
            <button
                class="af-btn px-5 py-3"
                disabled=move || context.auth_loading.get() || busy.get()
                on:click=move |_| consent(false)
            >
                {move || context.t("Consent.deny")}
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::{consent_decision, invalid_request_reason, ConsentDecision, ConsentRequest};

    #[test]
    fn consent_details_require_a_client_code_flow_and_safe_callback() {
        let mut request = ConsentRequest {
            client_id: "app".into(),
            response_type: "code".into(),
            redirect_uri: "https://app.example/callback".into(),
            ..ConsentRequest::default()
        };
        assert_eq!(invalid_request_reason(&request), None);
        request.redirect_uri = "http://app.example/callback".into();
        assert_eq!(
            invalid_request_reason(&request),
            Some("Consent.invalidCallback")
        );
        request.response_type = "token".into();
        assert_eq!(invalid_request_reason(&request), Some("Consent.codeFlow"));
        request.client_id = " ".into();
        assert_eq!(
            invalid_request_reason(&request),
            Some("Consent.missingClient")
        );
    }

    #[test]
    fn unauthenticated_denial_never_selects_an_external_redirect() {
        // Callback and state query parameters cannot affect this local action.
        assert_eq!(consent_decision(false, false), ConsentDecision::DenyLocally);
        assert_eq!(consent_decision(false, true), ConsentDecision::RequireLogin);
        assert_eq!(consent_decision(true, false), ConsentDecision::Submit);
        assert_eq!(consent_decision(true, true), ConsentDecision::Submit);
    }
}
