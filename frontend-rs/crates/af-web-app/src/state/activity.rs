//! Tells the server when someone uses AetherFlow, which is what keeps them
//! signed in. The refresh timer of an open tab does not count as use, so a
//! forgotten tab signs out by itself.
use super::AppContext;
use af_web_core::api::ApiClient;
use gloo_events::{EventListener, EventListenerOptions};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

const ACTIVITY_PATH: &str = "/api/v1/auth/sessions/activity";
/// Use is reported at most this often. The limit it counts towards is in days.
const REPORT_INTERVAL_MS: f64 = 300_000.0;
const RETRY_INTERVAL_MS: f64 = 15_000.0;

pub(super) fn install_activity_reports(context: AppContext) {
    let next_report = StoredValue::new_local(0.0_f64);
    let report = move || {
        let now = js_sys::Date::now();
        if now < next_report.get_value() || context.user.with_untracked(Option::is_none) {
            return;
        }
        next_report.set_value(now + REPORT_INTERVAL_MS);
        spawn_local(async move {
            if ApiClient.post(ACTIVITY_PATH, None).await.is_err() {
                next_report.try_set_value(js_sys::Date::now() + RETRY_INTERVAL_MS);
            }
        });
    };

    // Opening the page is use, once the server has confirmed who is signed in.
    // A tab the browser restores in the background is not, and neither is one
    // that has been waiting for an unreachable server since it was opened.
    let opened_at = js_sys::Date::now();
    Effect::new(move |opened: Option<bool>| {
        let signed_in = context.user.with(Option::is_some);
        let just_opened = js_sys::Date::now() - opened_at < REPORT_INTERVAL_MS;
        if opened != Some(true) && signed_in && just_opened && document_is_visible() {
            report();
        }
        opened == Some(true) || signed_in
    });

    let Some(window) = web_sys::window() else {
        return;
    };
    let listeners = ["pointerdown", "keydown", "wheel"].map(|kind| {
        EventListener::new_with_options(
            &window,
            kind,
            EventListenerOptions::run_in_capture_phase(),
            move |event| {
                // Scripts can dispatch events too; only the browser's own count.
                if event.is_trusted() {
                    report();
                }
            },
        )
    });
    let listeners = StoredValue::new_local(Some(listeners));
    on_cleanup(move || listeners.set_value(None));
}

fn document_is_visible() -> bool {
    web_sys::window()
        .and_then(|window| window.document())
        .is_some_and(|document| !document.hidden())
}
