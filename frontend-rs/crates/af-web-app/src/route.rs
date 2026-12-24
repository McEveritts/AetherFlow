//! Which page the address selects. Every change loads a new document, apart from
//! the redirect to sign-in on a page that never held an account.
use crate::state::{current_path, navigate, AppContext};
use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Login,
    Consent,
    Device,
    Share,
    Dashboard,
}

impl Route {
    pub fn from_path(path: &str) -> Self {
        match path.trim_end_matches('/') {
            "/login" => Self::Login,
            "/oauth/consent" => Self::Consent,
            "/oauth/device" => Self::Device,
            "/share" => Self::Share,
            _ => Self::Dashboard,
        }
    }

    pub fn current() -> Self {
        let path = web_sys::window().and_then(|window| window.location().pathname().ok());
        Self::from_path(path.as_deref().unwrap_or("/"))
    }

    /// The title key of a standalone page. The dashboard is titled by its tab.
    pub fn title(self) -> Option<&'static str> {
        match self {
            Self::Login => Some("Routes.signIn"),
            Self::Consent => Some("Routes.consentHeading"),
            Self::Device => Some("Routes.deviceHeading"),
            Self::Share => Some("Routes.shareHeading"),
            Self::Dashboard => None,
        }
    }
}

/// Open the sign-in page, which returns here afterwards.
pub fn redirect_to_login(context: AppContext, route: RwSignal<Route>) {
    let target = format!(
        "/login?returnTo={}",
        js_sys::encode_uri_component(&current_path())
    );
    // Every way an account leaves this page raises the session epoch. Reload
    // then: only a new document surely holds nothing of that account.
    let no_account_seen = context.session_epoch.get_untracked() == 0;
    if no_account_seen && replace_url(&target) {
        route.set(Route::Login);
    } else {
        navigate(&target);
    }
}

fn replace_url(path: &str) -> bool {
    web_sys::window()
        .and_then(|window| window.history().ok())
        .is_some_and(|history| {
            history
                .replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(path))
                .is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::Route;

    #[test]
    fn standalone_pages_are_selected_by_their_exact_path() {
        for (path, route) in [
            ("/login", Route::Login),
            ("/login/", Route::Login),
            ("/oauth/consent", Route::Consent),
            ("/oauth/device", Route::Device),
            ("/share", Route::Share),
            ("/", Route::Dashboard),
            ("/settings", Route::Dashboard),
            ("/login/extra", Route::Dashboard),
        ] {
            assert_eq!(Route::from_path(path), route, "{path}");
            assert_eq!(route.title().is_none(), route == Route::Dashboard);
        }
    }
}
