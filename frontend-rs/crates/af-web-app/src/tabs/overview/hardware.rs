//! Hardware profile disclosure (processor, memory banks, accelerators, drives, uptime).
use super::telemetry::*;
use crate::state::{app, ApiResource};
use crate::tabs::l10n::{tt, tt_with};
use af_web_core::models::{HardwareReport, SystemMetrics};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;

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

/// A count the host reported. Zero means that it could not read one.
fn reported(count: impl Into<i64>) -> Option<String> {
    Some(count.into())
        .filter(|count| *count > 0)
        .map(|count| count.to_string())
}

/// Installed memory in GiB, rounded to one decimal.
fn memory_gib(total_bytes: i64) -> Option<f64> {
    let gib = (total_bytes as f64 / BYTES_PER_GIB * 10.0).round() / 10.0;
    (gib > 0.0).then_some(gib)
}

fn format_capacity_gib(gib: f64) -> String {
    if gib.fract() == 0.0 {
        format!("{gib:.0}")
    } else {
        format!("{gib:.1}")
    }
}

/// `name · product` for a network adapter. The PCI database says "Unknown" for a
/// product that it does not list.
fn device_label<'a>(name: &'a str, product: &'a str) -> Option<std::borrow::Cow<'a, str>> {
    let (name, product) = (name.trim(), product.trim());
    match (
        !name.is_empty(),
        !product.is_empty() && product != "Unknown" && product != name,
    ) {
        (true, true) => Some(format!("{name} · {product}").into()),
        (true, false) => Some(name.into()),
        (false, true) => Some(product.into()),
        (false, false) => None,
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

fn hardware_summary_facts(
    hardware: &HardwareReport,
    metrics: Option<&SystemMetrics>,
) -> Vec<HardwareSummaryFact> {
    let mut facts = Vec::with_capacity(4);

    let cpu = hardware.cpu.as_ref();
    let cores = cpu.and_then(|cpu| reported(cpu.cores));
    let threads = cpu.and_then(|cpu| reported(cpu.threads));
    match (cores, threads) {
        (Some(cores), Some(threads)) => {
            facts.push(HardwareSummaryFact::CoresThreads { cores, threads });
        }
        (Some(cores), None) => facts.push(HardwareSummaryFact::Cores(cores)),
        (None, Some(threads)) => facts.push(HardwareSummaryFact::Threads(threads)),
        (None, None) => {}
    }

    let memory = hardware.memory.as_ref();
    let mem_type = memory
        .map(|memory| memory.mem_type.trim())
        .filter(|kind| !is_hardware_sentinel(kind))
        .map(str::to_string);
    let capacity = memory
        .and_then(|memory| memory_gib(memory.total_bytes))
        .map(format_capacity_gib);
    match (mem_type, capacity) {
        (Some(mem_type), Some(capacity)) => {
            facts.push(HardwareSummaryFact::MemoryTypeCapacity { mem_type, capacity });
        }
        (None, Some(capacity)) => facts.push(HardwareSummaryFact::MemoryCapacity(capacity)),
        (Some(mem_type), None) => facts.push(HardwareSummaryFact::MemoryType(mem_type)),
        (None, None) => {}
    }

    let gpu_count = if hardware.gpus.is_empty() {
        metrics.map_or(0, |metrics| metrics.gpus.len())
    } else {
        hardware.gpus.len()
    };
    if gpu_count > 0 {
        facts.push(HardwareSummaryFact::Accelerators(gpu_count));
    }

    let uptime = normalize_uptime(metrics.map_or("", |metrics| metrics.uptime.as_str()));
    if !is_hardware_sentinel(&uptime) {
        facts.push(HardwareSummaryFact::Uptime(uptime));
    }

    facts
}

#[component]
pub(super) fn HardwareProfile(hardware: ApiResource<HardwareReport>) -> impl IntoView {
    let context = app();
    let summary_facts = Memo::new(move |_| {
        hardware.data.with(|report| {
            context
                .metrics
                .with(|metrics| hardware_summary_facts(report, metrics.as_ref()))
        })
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
                            let unavailable = || tt(context, "Unavailable");
                            let mhz = context
                                .metrics
                                .with(|metrics| Some(metrics.as_ref()?.cpu_freq_mhz))
                                .filter(|mhz| *mhz > 0.0)
                                .map_or_else(unavailable, |mhz| format!("{mhz:.0}"));
                            hardware.data.with(|report| {
                                let locale = crate::tabs::l10n::locale(context);
                                let cpu = report.cpu.as_ref();
                                let cores = cpu.and_then(|cpu| reported(cpu.cores));
                                let threads = cpu.and_then(|cpu| reported(cpu.threads));
                                tt_with(
                                    context,
                                    "{model} · {cores} cores / {threads} threads · {mhz} MHz",
                                    &[
                                        ("model", &label(&locale, cpu_model(report))),
                                        ("cores", &cores.unwrap_or_else(unavailable)),
                                        ("threads", &threads.unwrap_or_else(unavailable)),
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
                            let unavailable = || tt(context, "Unavailable");
                            hardware.data.with(|report| {
                                let locale = crate::tabs::l10n::locale(context);
                                let memory = report.memory.as_ref();
                                let kind = memory.map_or("", |memory| memory.mem_type.as_str());
                                let capacity = memory
                                    .and_then(|memory| memory_gib(memory.total_bytes))
                                    .map(|gib| format!("{gib:.1}"));
                                let banks = memory.and_then(|memory| reported(memory.banks));
                                tt_with(
                                    context,
                                    "{type} · {capacity} GiB · {banks} banks",
                                    &[
                                        ("type", &label(&locale, kind)),
                                        ("capacity", &capacity.unwrap_or_else(unavailable)),
                                        ("banks", &banks.unwrap_or_else(unavailable)),
                                    ],
                                )
                            })
                        }}
                    </dd>
                </div>
                <div>
                    <dt>{move || tt(context, "Accelerators & NICs")}</dt>
                    {move || {
                        hardware.data.with(|report| {
                            let gpus = report.gpus.iter().map(|gpu| ("", gpu.product.as_str()));
                            let adapters = report
                                .network
                                .iter()
                                .map(|nic| (nic.name.as_str(), nic.product.as_str()));
                            gpus.chain(adapters)
                                .map(|(name, product)| {
                                    let device = device_label(name, product)
                                        .map(|device| device.into_owned())
                                        .unwrap_or_else(|| tt(context, "Unavailable"));
                                    view! { <dd>{device}</dd> }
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
                            context.metrics.with(|metrics| {
                                let uptime = metrics.as_ref().map(|metrics| metrics.uptime.as_str());
                                label(&locale, uptime.unwrap_or_default())
                            })
                        }}
                    </dd>
                    {move || {
                        hardware.data.with(|report| {
                            let locale = crate::tabs::l10n::locale(context);
                            report
                                .storage
                                .iter()
                                .map(|drive| {
                                    let model = if drive.model.trim().is_empty() {
                                        &drive.name
                                    } else {
                                        &drive.model
                                    };
                                    let size = bytes(&locale, Some(drive.size_bytes as f64));
                                    view! {
                                        <dd class="af-ov-hw-sub">
                                            {format!("{} · {size}", label(&locale, model))}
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
    use af_web_core::models::{CpuInfo, GpuMetric, MemoryInfo};

    #[test]
    fn the_summary_lists_only_what_the_host_reported() {
        let hardware = HardwareReport {
            cpu: Some(CpuInfo {
                cores: 8,
                threads: 0,
                ..Default::default()
            }),
            memory: Some(MemoryInfo {
                total_bytes: 33_500_000_000,
                mem_type: "Unknown".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let metrics = SystemMetrics {
            uptime: "up 3 days".into(),
            gpus: vec![GpuMetric::default()],
            ..Default::default()
        };
        assert_eq!(
            hardware_summary_facts(&hardware, Some(&metrics)),
            [
                HardwareSummaryFact::Cores("8".into()),
                HardwareSummaryFact::MemoryCapacity("31.2".into()),
                HardwareSummaryFact::Accelerators(1),
                HardwareSummaryFact::Uptime("3 days".into()),
            ]
        );
        assert!(hardware_summary_facts(&HardwareReport::default(), None).is_empty());
    }

    #[test]
    fn a_device_without_a_known_product_shows_its_name() {
        assert_eq!(device_label("eth0", "I225-V").unwrap(), "eth0 · I225-V");
        assert_eq!(device_label("eth0", "Unknown").unwrap(), "eth0");
        assert_eq!(device_label("", "Arc A380").unwrap(), "Arc A380");
        assert_eq!(device_label("", "Unknown"), None);
    }
}
