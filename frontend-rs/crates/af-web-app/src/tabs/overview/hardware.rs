//! Hardware profile disclosure (processor, memory banks, accelerators, drives, uptime).
use super::telemetry::*;
use crate::state::{app, ApiResource};
use crate::tabs::l10n::{tt, tt_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
enum HardwareSummaryFact {
    CoresThreads { cores: String, threads: String },
    Cores(String),
    Threads(String),
    MemoryTypeCapacity { mem_type: String, capacity: String },
    MemoryCapacity(String),
    MemoryType(String),
    Accelerators(usize),
    Uptime(String),
}

fn is_hardware_sentinel(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("unknown")
        || trimmed.eq_ignore_ascii_case("unavailable")
        || trimmed.eq_ignore_ascii_case("n/a")
        || trimmed.eq_ignore_ascii_case("na")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("null")
        || trimmed == "-"
        || trimmed == "—"
        || trimmed == "--"
}

fn positive_count(value: &Value, paths: &[&str]) -> Option<String> {
    let count = number(value, paths)
        .or_else(|| raw_text(value, paths).and_then(|raw| raw.trim().parse::<f64>().ok()))?;
    if count.is_finite() && count >= 1.0 {
        Some(format!("{:.0}", count.trunc()))
    } else {
        None
    }
}

fn format_capacity_gib(hw: &Value) -> Option<String> {
    let paths = &["/memory/total_gb", "/ram/total_gb"];
    let gb = number(hw, paths)
        .or_else(|| raw_text(hw, paths).and_then(|raw| raw.trim().parse::<f64>().ok()))?;
    if !gb.is_finite() || gb <= 0.0 {
        return None;
    }
    let tenths = (gb * 10.0).round();
    if !tenths.is_finite() || tenths < 1.0 {
        return None;
    }
    let gib = tenths / 10.0;
    if (gib - gib.round()).abs() < 0.05 {
        Some(format!("{gib:.0}"))
    } else {
        Some(format!("{gib:.1}"))
    }
}

fn normalize_uptime(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("Up ")
        .or_else(|| trimmed.strip_prefix("up "))
    {
        rest.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn hardware_summary_facts(hw: &Value, metrics: &Value) -> Vec<HardwareSummaryFact> {
    let mut facts = Vec::with_capacity(4);

    let cores = positive_count(hw, &["/cpu/cores"]);
    let threads = positive_count(hw, &["/cpu/threads"]);
    match (cores, threads) {
        (Some(cores), Some(threads)) => {
            facts.push(HardwareSummaryFact::CoresThreads { cores, threads });
        }
        (Some(cores), None) => facts.push(HardwareSummaryFact::Cores(cores)),
        (None, Some(threads)) => facts.push(HardwareSummaryFact::Threads(threads)),
        (None, None) => {}
    }

    let mem_type =
        raw_text(hw, &["/memory/type", "/ram/type"]).filter(|s| !is_hardware_sentinel(s));
    let capacity = format_capacity_gib(hw);
    match (mem_type, capacity) {
        (Some(mem_type), Some(capacity)) => {
            facts.push(HardwareSummaryFact::MemoryTypeCapacity { mem_type, capacity });
        }
        (None, Some(capacity)) => facts.push(HardwareSummaryFact::MemoryCapacity(capacity)),
        (Some(mem_type), None) => facts.push(HardwareSummaryFact::MemoryType(mem_type)),
        (None, None) => {}
    }

    let hw_gpus = list(hw, &["/gpus"]).len();
    let gpu_count = if hw_gpus > 0 {
        hw_gpus
    } else {
        list(metrics, &["/gpus"]).len()
    };
    if gpu_count > 0 {
        facts.push(HardwareSummaryFact::Accelerators(gpu_count));
    }

    if let Some(uptime) = raw_text(metrics, &["/uptime"]).filter(|s| !is_hardware_sentinel(s)) {
        let normalized = normalize_uptime(&uptime);
        if !normalized.is_empty() && !is_hardware_sentinel(&normalized) {
            facts.push(HardwareSummaryFact::Uptime(normalized));
        }
    }

    facts
}

#[component]
pub(super) fn HardwareProfile(hardware: ApiResource, hardware_view: Memo<Value>) -> impl IntoView {
    let context = app();
    let summary_facts = Memo::new(move |_| {
        hardware_view.with(|hw| context.metrics.with(|m| hardware_summary_facts(hw, m)))
    });
    view! {
        <details class="af-v2-panel af-v2-disclosure af-ov-hw">
            <summary>
                <Icon name=IconName::ChevronDown class="af-v2-disclosure-chev" />
                <span class="af-ov-hw-title">
                    {move || tt(context, "Overview.hardwareProfile")}
                </span>
                <Show when=move || !summary_facts.with(Vec::is_empty)>
                    <span class="af-ov-hw-facts">
                        {move || {
                            summary_facts
                                .get()
                                .into_iter()
                                .map(|fact| {
                                    let label = match fact {
                                        HardwareSummaryFact::CoresThreads { cores, threads } => {
                                            tt_with(
                                                context,
                                                "{cores} cores / {threads} threads",
                                                &[("cores", &cores), ("threads", &threads)],
                                            )
                                        }
                                        HardwareSummaryFact::Cores(cores) => tt_with(
                                            context,
                                            "{cores} cores",
                                            &[("cores", &cores)],
                                        ),
                                        HardwareSummaryFact::Threads(threads) => tt_with(
                                            context,
                                            "{threads} threads",
                                            &[("threads", &threads)],
                                        ),
                                        HardwareSummaryFact::MemoryTypeCapacity {
                                            mem_type,
                                            capacity,
                                        } => {
                                            let localized_type = tt(context, &mem_type);
                                            tt_with(
                                                context,
                                                "{type} · {capacity} GiB",
                                                &[
                                                    ("type", &localized_type),
                                                    ("capacity", &capacity),
                                                ],
                                            )
                                        }
                                        HardwareSummaryFact::MemoryCapacity(capacity) => tt_with(
                                            context,
                                            "{capacity} GiB",
                                            &[("capacity", &capacity)],
                                        ),
                                        HardwareSummaryFact::MemoryType(mem_type) => {
                                            tt(context, &mem_type)
                                        }
                                        HardwareSummaryFact::Accelerators(1) => {
                                            tt(context, "1 accelerator")
                                        }
                                        HardwareSummaryFact::Accelerators(count) => tt_with(
                                            context,
                                            "{count} accelerators",
                                            &[("count", &count.to_string())],
                                        ),
                                        HardwareSummaryFact::Uptime(uptime) => tt_with(
                                            context,
                                            "Up {uptime}",
                                            &[("uptime", &uptime)],
                                        ),
                                    };
                                    view! { <span>{label}</span> }
                                })
                                .collect_view()
                        }}
                    </span>
                </Show>
            </summary>
            <Show when=move || hardware.loading.get()>
                <p role="status" class="af-ov-hw-status">
                    {move || tt(context, "Reading hardware…")}
                </p>
            </Show>
            <Show when=move || hardware.error.get().is_some()>
                <p role="alert" class="af-ov-hw-error">
                    <span>{move || tt(context, "Hardware report unavailable.")}</span>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-tone="accent"
                        on:click=move |_| hardware.refresh()
                    >
                        {move || tt(context, "Retry")}
                    </button>
                </p>
            </Show>
            <dl class="af-ov-hw-body">
                <div>
                    <dt>{move || tt(context, "Processor")}</dt>
                    <dd>
                        {move || {
                            hardware_view.with(|v| {
                                let locale = crate::tabs::l10n::locale(context);
                                let mhz = context
                                    .metrics
                                    .with(|m| number(m, &["/cpu_freq_mhz"]))
                                    .filter(|mhz| *mhz > 0.0)
                                    .or_else(|| {
                                        number(v, &["/cpu/frequency_mhz", "/cpu/freq_mhz", "/cpu/mhz"])
                                    })
                                    .map(|mhz| format!("{mhz:.0}"))
                                    .unwrap_or_else(|| tt(context, "Unavailable"));
                                tt_with(
                                    context,
                                    "{model} · {cores} cores / {threads} threads · {mhz} MHz",
                                    &[
                                        ("model", &text(&locale, v, &["/cpu/model"])),
                                        ("cores", &text(&locale, v, &["/cpu/cores"])),
                                        ("threads", &text(&locale, v, &["/cpu/threads"])),
                                        ("mhz", &mhz),
                                    ],
                                )
                            })
                        }}
                    </dd>
                </div>
                <div>
                    <dt>{move || tt(context, "Memory banks")}</dt>
                    <dd>
                        {move || {
                            hardware_view.with(|v| {
                                let locale = crate::tabs::l10n::locale(context);
                                let mem_type = tt(
                                    context,
                                    &text(&locale, v, &["/memory/type", "/ram/type"]),
                                );
                                let capacity = text(&locale, v, &["/memory/total_gb", "/ram/total_gb"]);
                                let banks = text(&locale, v, &["/memory/bank_count"]);
                                tt_with(
                                    context,
                                    "{type} · {capacity} GiB · {banks} banks",
                                    &[
                                        ("type", &mem_type),
                                        ("capacity", &capacity),
                                        ("banks", &banks),
                                    ],
                                )
                            })
                        }}
                    </dd>
                    {move || {
                        hardware_view.with(|v| {
                            list(v, &["/memory/banks", "/ram/banks", "/memory_banks"])
                                .into_iter()
                                .map(|bank| {
                                    view! {
                                        <dd class="af-ov-hw-sub">
                                            {move || {
                                                let locale = crate::tabs::l10n::locale(context);
                                                format!(
                                                    "{} · {} · {} GB",
                                                    text(&locale, &bank, &["/locator", "/slot"]),
                                                    text(&locale, &bank, &["/type"]),
                                                    text(&locale, &bank, &["/size_gb", "/capacity_gb"]),
                                                )
                                            }}
                                        </dd>
                                    }
                                })
                                .collect_view()
                        })
                    }}
                </div>
                <div>
                    <dt>{move || tt(context, "Accelerators & NICs")}</dt>
                    {move || {
                        hardware_view.with(|v| {
                            let mut items = list(v, &["/gpus"]);
                            items.extend(list(
                                v,
                                &[
                                    "/network_interfaces",
                                    "/network/interfaces",
                                    "/nics",
                                    "/network",
                                ],
                            ));
                            items
                                .into_iter()
                                .map(|item| {
                                    view! {
                                        <dd>
                                            {move || {
                                                let name = raw_text(&item, &["/name", "/interface"]);
                                                let model = raw_text(&item, &["/product", "/model"])
                                                    .filter(|label| label != "Unknown");
                                                match (name, model) {
                                                    (Some(name), Some(model)) if name != model => {
                                                        format!("{name} · {model}")
                                                    }
                                                    (Some(name), _) => name,
                                                    (_, Some(model)) => model,
                                                    _ => tt(context, "Unavailable"),
                                                }
                                            }}
                                        </dd>
                                    }
                                })
                                .collect_view()
                        })
                    }}
                </div>
                <div>
                    <dt>{move || tt(context, "Physical drives / uptime")}</dt>
                    <dd>
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            context.metrics.with(|v| text(&locale, v, &["/uptime"]))
                        }}
                    </dd>
                    {move || {
                        hardware_view.with(|v| {
                            list(v, &["/storage", "/disks", "/storage/drives", "/drives"])
                                .into_iter()
                                .map(|drive| {
                                    view! {
                                        <dd class="af-ov-hw-sub">
                                            {move || {
                                                let locale = crate::tabs::l10n::locale(context);
                                                format!(
                                                    "{} · {}",
                                                    text(
                                                        &locale,
                                                        &drive,
                                                        &["/model", "/name", "/device"],
                                                    ),
                                                    number(&drive, &["/size_bytes"])
                                                        .map(|n| bytes(&locale, Some(n)))
                                                        .unwrap_or_else(|| {
                                                            text(
                                                                &locale,
                                                                &drive,
                                                                &["/size", "/size_gb", "/capacity_gb"],
                                                            )
                                                        }),
                                                )
                                            }}
                                        </dd>
                                    }
                                })
                                .collect_view()
                        })
                    }}
                </div>
            </dl>
        </details>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hardware_summary_omits_missing_and_unknown_fields() {
        let empty = json!({});
        assert!(hardware_summary_facts(&empty, &empty).is_empty());

        let partial = json!({
            "cpu": { "cores": 16 },
            "memory": { "type": "Unknown", "total_gb": 64.0 }
        });
        let metrics = json!({ "uptime": "Up 3 days, 2 hours", "gpus": [{"name": "RTX"}] });
        assert_eq!(
            hardware_summary_facts(&partial, &metrics),
            vec![
                HardwareSummaryFact::Cores("16".into()),
                HardwareSummaryFact::MemoryCapacity("64".into()),
                HardwareSummaryFact::Accelerators(1),
                HardwareSummaryFact::Uptime("3 days, 2 hours".into()),
            ]
        );
    }

    #[test]
    fn hardware_summary_includes_all_present_facts_and_formats_capacity() {
        let hw = json!({
            "cpu": { "cores": 32, "threads": 64 },
            "memory": { "type": "DDR4", "total_gb": 128.0 },
            "gpus": [{"name": "RTX 4000"}, {"name": "Arc Pro A40"}]
        });
        let metrics = json!({ "uptime": "12 days, 4 hours" });
        assert_eq!(
            hardware_summary_facts(&hw, &metrics),
            vec![
                HardwareSummaryFact::CoresThreads {
                    cores: "32".into(),
                    threads: "64".into(),
                },
                HardwareSummaryFact::MemoryTypeCapacity {
                    mem_type: "DDR4".into(),
                    capacity: "128".into(),
                },
                HardwareSummaryFact::Accelerators(2),
                HardwareSummaryFact::Uptime("12 days, 4 hours".into()),
            ]
        );
    }

    #[test]
    fn format_capacity_gib_rejects_zero_negative_non_finite_and_sentinels() {
        for bad in [
            json!(0),
            json!(0.0),
            json!(0.01),
            json!(0.03),
            json!(0.049),
            json!(-4),
            json!(-0.1),
            json!("0"),
            json!(" 0 "),
            json!("0.01"),
            json!("0.04"),
            json!("-4"),
            json!("NaN"),
            json!("inf"),
            json!("-inf"),
            json!("Infinity"),
            json!("unknown"),
            json!("Unknown"),
            json!("unavailable"),
            json!("Unavailable"),
            json!("n/a"),
            json!("N/A"),
            json!("—"),
            json!(""),
            json!("16GB"),
            json!("128 GiB"),
            json!("approx 64"),
        ] {
            let hw = json!({ "memory": { "total_gb": bad } });
            assert_eq!(
                format_capacity_gib(&hw),
                None,
                "expected None for total_gb={}",
                hw["memory"]["total_gb"]
            );
        }

        assert_eq!(
            format_capacity_gib(&json!({ "memory": { "total_gb": 0.05 } })),
            Some("0.1".into())
        );
        assert_eq!(
            format_capacity_gib(&json!({ "memory": { "total_gb": 0.5 } })),
            Some("0.5".into())
        );
        assert_eq!(
            format_capacity_gib(&json!({ "memory": { "total_gb": 0.96 } })),
            Some("1".into())
        );
        assert_eq!(
            format_capacity_gib(&json!({ "memory": { "total_gb": 64.0 } })),
            Some("64".into())
        );
        assert_eq!(
            format_capacity_gib(&json!({ "memory": { "total_gb": 63.5 } })),
            Some("63.5".into())
        );
        assert_eq!(
            format_capacity_gib(&json!({ "ram": { "total_gb": "128" } })),
            Some("128".into())
        );
        assert_eq!(
            format_capacity_gib(&json!({ "ram": { "total_gb": " 128 " } })),
            Some("128".into())
        );
    }

    #[test]
    fn hardware_summary_omits_non_positive_cores_threads_and_bad_capacity() {
        let zero_payload = json!({
            "cpu": { "cores": 0, "threads": 0 },
            "memory": { "type": "n/a", "total_gb": 0 }
        });
        assert!(hardware_summary_facts(&zero_payload, &json!({})).is_empty());

        let negative_and_sentinel = json!({
            "cpu": { "cores": -4, "threads": "0" },
            "memory": { "type": "DDR5", "total_gb": "Unknown" }
        });
        assert_eq!(
            hardware_summary_facts(&negative_and_sentinel, &json!({ "uptime": "n/a" })),
            vec![HardwareSummaryFact::MemoryType("DDR5".into())]
        );

        let partial_threads_only = json!({
            "cpu": { "cores": 0, "threads": 16 },
            "memory": { "total_gb": -8 }
        });
        assert_eq!(
            hardware_summary_facts(&partial_threads_only, &json!({})),
            vec![HardwareSummaryFact::Threads("16".into())]
        );

        let partial_cores_only = json!({
            "cpu": { "cores": 8, "threads": 0 }
        });
        assert_eq!(
            hardware_summary_facts(&partial_cores_only, &json!({})),
            vec![HardwareSummaryFact::Cores("8".into())]
        );
    }
}
