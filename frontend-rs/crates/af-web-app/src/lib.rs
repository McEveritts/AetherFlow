//! Browser application boundary. Wave 2 builders own individual tabs; context,
//! request resources, worker pool and design-system components are shared APIs.
pub mod routes;
pub mod shell;
pub mod state;
pub mod tabs;
pub mod unreachable;

use leptos::prelude::*;
use state::AppContext;
#[component]
pub fn App() -> impl IntoView {
    let context = AppContext::new();
    provide_context(context);
    Effect::new(move |_| state::apply_theme_dom(&context.theme.get()));
    Effect::new(move |_| state::apply_display_preferences_dom(context));
    state::install_session(context);
    if let Some(window) = web_sys::window() {
        if window.is_secure_context() {
            let promise = window.navigator().service_worker().register("/sw.js");
            wasm_bindgen_futures::spawn_local(async move {
                let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
            });
        }
    }
    let path = web_sys::window()
        .and_then(|w| w.location().pathname().ok())
        .unwrap_or_else(|| "/".into());
    let public_title = match path.trim_end_matches('/') {
        "/login" => Some("Routes.signIn"),
        "/oauth/consent" => Some("Routes.consentHeading"),
        "/oauth/device" => Some("Routes.deviceHeading"),
        "/share" => Some("Routes.shareHeading"),
        _ => None,
    };
    Effect::new(move |_| {
        context.catalog_revision.track();
        let title = match public_title {
            Some(key) => context.t(key),
            None => state::clamp_tab_for_role(context.tab.get(), context.is_admin())
                .localized_label(&context.locale.get()),
        };
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            document.set_title(&format!("{title} · AetherFlow"));
        }
    });
    let skip_target = if public_title.is_some() {
        "#main-content"
    } else {
        "#dashboard-content"
    };
    view! {<a href=skip_target class="af-skip-link">{move || context.t("Shell.skipToContent")}</a>{match path.trim_end_matches('/'){
        "/login"=>view!{<routes::LoginPage/>}.into_any(),
        "/oauth/consent"=>view!{<routes::ConsentPage/>}.into_any(),
        "/oauth/device"=>view!{<shell::AuthGuard><routes::DevicePage/></shell::AuthGuard>}.into_any(),
        "/share"=>view!{<routes::SharePage/>}.into_any(),
        _=>view!{<shell::AuthGuard><DashboardRoute/></shell::AuthGuard>}.into_any(),
    }}<shell::ToastContainer/>}
}

#[component]
fn DashboardRoute() -> impl IntoView {
    let context = state::app();
    Effect::new(move |_| {
        context.normalize_fallback_url(state::clamp_tab_for_role(
            context.tab.get(),
            context.is_admin(),
        ));
    });
    view! { <shell::Dashboard/> }
}
