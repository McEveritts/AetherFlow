//! Browser application boundary. Wave 2 builders own individual tabs; context,
//! request resources, worker pool and design-system components are shared APIs.
#[cfg(target_arch = "wasm32")]
pub mod crash;
pub mod route;
pub mod routes;
pub mod shell;
pub mod tabs;
pub mod unreachable;

// Moved to `af-web-shared`. Code in this crate keeps the old path.
pub use af_web_shared::state;

use leptos::prelude::*;
use route::Route;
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
    let route = RwSignal::new(Route::current());
    provide_context(route);
    Effect::new(move |_| {
        context.catalog_revision.track();
        let title = match route.get().title() {
            Some(key) => context.t(key),
            None => state::clamp_tab_for_role(context.tab.get(), context.is_admin())
                .localized_label(&context.locale.get()),
        };
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            document.set_title(&format!("{title} · AetherFlow"));
        }
    });
    let skip_target = move || match route.get() {
        Route::Dashboard => "#dashboard-content",
        _ => "#main-content",
    };
    view! {<a href=skip_target class="af-skip-link">{move || context.t("Shell.skipToContent")}</a>{move || match route.get(){
        Route::Login=>view!{<routes::LoginPage/>}.into_any(),
        Route::Consent=>view!{<routes::ConsentPage/>}.into_any(),
        Route::Device=>view!{<shell::AuthGuard><routes::DevicePage/></shell::AuthGuard>}.into_any(),
        Route::Share=>view!{<routes::SharePage/>}.into_any(),
        Route::Dashboard=>view!{<shell::AuthGuard><DashboardRoute/></shell::AuthGuard>}.into_any(),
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
