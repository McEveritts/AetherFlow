//! `ServiceCredentials`: reveal/copy body of the "Credentials for {name}" dialog.
use super::helpers::*;
use crate::state::{app, AppContext};
use crate::tabs::l10n::{tt, tt_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

/// Accessible name and title of a credential's copy button. The three fields `card.rs` emits get whole
/// sentence-case keys ("Copy username", not "Copy Username"), so each locale controls its own casing. Any
/// other label falls back to "Copy {label}" to keep names distinct, and a blank one to "Copy".
fn copy_credential_label(context: AppContext, label: &str) -> String {
    match label {
        "API key" => tt(context, "Copy API key"),
        "Username" => tt(context, "Copy username"),
        "Password" => tt(context, "Copy password"),
        _ => {
            let translated = tt(context, label);
            if translated.trim().is_empty() {
                tt(context, "Copy")
            } else {
                tt_with(context, "Copy {label}", &[("label", &translated)])
            }
        }
    }
}

#[component]
pub(super) fn ServiceCredentials(credentials: Signal<Vec<(String, String)>>) -> impl IntoView {
    let context = app();
    let reveal = RwSignal::new(false);
    Effect::new(move |_| {
        if !context.is_admin() {
            reveal.set(false);
        }
    });
    view! {
        <Show when=move || context.is_admin() && !credentials.with(Vec::is_empty)>
            <div data-ui="v2" class="af-svc-creds">
                <div class="af-svc-cred-list">
                    {move || {
                        credentials
                            .get()
                            .into_iter()
                            .map(|(label, value)| {
                                let shown_text = value.clone();
                                let aria_label_key = label.clone();
                                let title_label_key = label.clone();
                                view! {
                                    <div class="af-svc-cred">
                                        <span class="af-svc-cred-label">
                                            {move || tt(context, &label)}
                                        </span>
                                        <code
                                            class="af-svc-cred-val"
                                            // Revealed values wrap in full (CSS); only the mask stays one line.
                                            class:af-svc-cred-val--revealed=move || {
                                                context.is_admin() && reveal.get()
                                            }
                                        >
                                            {move || {
                                                if context.is_admin() && reveal.get() {
                                                    shown_text.clone()
                                                } else {
                                                    "••••••••".into()
                                                }
                                            }}
                                        </code>
                                        <button
                                            type="button"
                                            class="af-v2-icon-btn af-v2-icon-btn--sm"
                                            aria-label=move || {
                                                copy_credential_label(context, &aria_label_key)
                                            }
                                            title=move || {
                                                copy_credential_label(context, &title_label_key)
                                            }
                                            on:click=move |_| {
                                                if !context.is_admin() {
                                                    return;
                                                }
                                                let value = value.clone();
                                                spawn_local(async move {
                                                    match copy_text(&value).await {
                                                        Ok(()) => {
                                                            context.toast(
                                                                tt(context, "Credential copied"),
                                                                false,
                                                            )
                                                        }
                                                        Err(e) => {
                                                            context.toast(tt(context, &e), true)
                                                        }
                                                    }
                                                });
                                            }
                                        >
                                            <Icon name=IconName::Copy />
                                        </button>
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </div>
                <div class="af-svc-dlg-foot af-svc-dlg-foot--start">
                    <button
                        type="button"
                        class="af-v2-btn"
                        aria-pressed=move || reveal.get().to_string()
                        on:click=move |_| {
                            if context.is_admin() {
                                reveal.update(|v| *v = !*v);
                            }
                        }
                    >
                        {move || {
                            if reveal.get() {
                                view! {
                                    <Icon name=IconName::EyeOff />
                                    <span>{tt(context, "Hide credentials")}</span>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <Icon name=IconName::Eye />
                                    <span>{tt(context, "Reveal credentials")}</span>
                                }
                                .into_any()
                            }
                        }}
                    </button>
                </div>
            </div>
        </Show>
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::copy_credential_label;
    use crate::state::AppContext;
    use leptos::prelude::Owner;

    #[test]
    fn copy_credential_label_uses_sentence_case_per_field_names() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            assert_eq!(copy_credential_label(context, "API key"), "Copy API key");
            assert_eq!(copy_credential_label(context, "Username"), "Copy username");
            assert_eq!(copy_credential_label(context, "Password"), "Copy password");
            assert_eq!(copy_credential_label(context, "Token"), "Copy Token");
            assert_eq!(copy_credential_label(context, "   "), "Copy");
        });
    }
}
