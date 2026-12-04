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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauge_tone_and_width_clamp_and_classify_thresholds() {
        assert_eq!(gauge_tone(None), None);
        assert_eq!(gauge_tone(Some(f64::NAN)), None);
        assert_eq!(gauge_tone(Some(42.5)), None);
        assert_eq!(gauge_tone(Some(84.9)), None);
        assert_eq!(gauge_tone(Some(85.0)), Some("warn"));
        assert_eq!(gauge_tone(Some(94.9)), Some("warn"));
        assert_eq!(gauge_tone(Some(95.0)), Some("bad"));
        assert_eq!(gauge_tone(Some(120.0)), Some("bad"));

        assert_eq!(gauge_width(None), "0.0%");
        assert_eq!(gauge_width(Some(f64::INFINITY)), "0.0%");
        assert_eq!(gauge_width(Some(-5.0)), "0.0%");
        assert_eq!(gauge_width(Some(38.0)), "38.0%");
        assert_eq!(gauge_width(Some(105.0)), "100.0%");

        // aria-valuetext uses percent() and must never emit "NaN%" or "inf%".
        assert_eq!(percent(Some(f64::NAN)), "—");
        assert_eq!(percent(Some(f64::INFINITY)), "—");
        assert_eq!(percent(Some(f64::NEG_INFINITY)), "—");
        assert_eq!(percent(Some(38.0)), "38.0%");
    }
}
