//! What the user sees while a session check gets no answer from the server.
use crate::state::app;
use leptos::prelude::*;

#[component]
pub fn ServerUnreachable() -> impl IntoView {
    let context = app();
    // The count at the last click. It moves on when that check fails too.
    let retrying = RwSignal::new(None::<u32>);
    let busy = move || retrying.get() == Some(context.unanswered_checks.get().count);
    let unreadable = move || context.unanswered_checks.get().unreadable;
    view! {
        <div class="af-notice af-notice-danger mx-4 md:mx-8 my-4 max-w-xl">
            <div role="alert">
                <strong>
                    {move || context.t(if unreadable() { "Session.unreadable" } else { "Session.unreachable" })}
                </strong>
                <p>
                    {move || context.t(if unreadable() { "Session.unreadableDetail" } else { "Session.unreachableDetail" })}
                </p>
            </div>
            <button
                type="button"
                class="af-btn af-flush-start"
                aria-busy=move || busy().to_string()
                disabled=busy
                on:click=move |_| {
                    retrying.set(Some(context.unanswered_checks.get_untracked().count));
                    context.refresh_session();
                }
            >
                {move || context.t("Common.retry")}
            </button>
        </div>
    }
}
