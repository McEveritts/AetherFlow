//! Shared horizontal meter used by the telemetry cards and storage/GPU rows.
use crate::state::app;
use crate::tabs::l10n::tt;
use crate::tabs::overview::telemetry::*;
use leptos::prelude::*;

fn gauge_tone(value: Option<f64>) -> Option<&'static str> {
    match value.filter(|n| n.is_finite())? {
        n if n >= 95.0 => Some("bad"),
        n if n >= 85.0 => Some("warn"),
        _ => None,
    }
}

fn gauge_width(value: Option<f64>) -> String {
    let pct = value
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);
    format!("{pct:.1}%")
}

#[component]
pub(super) fn Gauge(
    #[prop(into)] label: Signal<String>,
    #[prop(into)] value: Signal<Option<f64>>,
) -> impl IntoView {
    let context = app();
    view! {
        <div
            role="meter"
            aria-label=move || tt(context, &label.get())
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow=move || {
                value
                    .get()
                    .filter(|n| n.is_finite())
                    .map(|n| n.clamp(0.0, 100.0).to_string())
            }
            aria-valuetext=move || percent(value.get())
            class="af-v2-meter"
            data-tone=move || gauge_tone(value.get())
        >
            <div
                class="af-v2-meter-fill"
                aria-hidden="true"
                style:width=move || gauge_width(value.get())
            />
        </div>
    }
}
