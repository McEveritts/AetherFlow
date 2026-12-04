//! Storage partitions, pool summary and GPU accelerators.
use super::gauge::Gauge;
use crate::state::app;
use crate::tabs::l10n::{tt, tt_with, EmptyState};
use crate::tabs::overview::telemetry::*;
use af_web_core::models::{DiskPartition, GpuMetric};
use leptos::prelude::*;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct StoragePartitionSummary {
    pub(super) row: Value,
    pub(super) mount: String,
    pub(super) total_gb: Option<f64>,
    pub(super) used_gb: Option<f64>,
    pub(super) usage_pct: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct StoragePoolSummary {
    pub(super) mounts: Vec<String>,
    pub(super) visible: Vec<StoragePartitionSummary>,
    pub(super) total_gb: Option<f64>,
    pub(super) used_gb: Option<f64>,
    pub(super) usage_pct: Option<f64>,
}

// The hardware collector's *_gb fields are bytes divided by 1024³.
const BYTES_PER_GIB: f64 = 1_073_741_824.0;

pub(super) fn storage_usage_tone(usage_pct: Option<f64>) -> Option<&'static str> {
    match usage_pct.filter(|n| n.is_finite()) {
        Some(n) if n >= 95.0 => Some("bad"),
        Some(n) if n >= 85.0 => Some("warn"),
        _ => None,
    }
}

fn format_temperature_c(temp: f64) -> Option<String> {
    if !temp.is_finite() {
        return None;
    }
    let rounded_tenth = (temp * 10.0).round() / 10.0;
    let normalized = if rounded_tenth == 0.0 {
        0.0
    } else {
        rounded_tenth
    };
    if (normalized - normalized.round()).abs() < 0.05 {
        let whole = normalized.round();
        let whole = if whole == 0.0 { 0.0 } else { whole };
        Some(format!("{whole:.0} °C"))
    } else {
        Some(format!("{normalized:.1} °C"))
    }
}

pub(super) fn gpu_temperature_label(gpu: &Value) -> Option<String> {
    if let Some(temp) = number(gpu, &["/temp", "/temperature", "/temperature_c"]) {
        return format_temperature_c(temp);
    }
    let raw = raw_text(gpu, &["/temp", "/temperature", "/temperature_c"])?;
    let stripped = raw
        .trim()
        .trim_end_matches("°C")
        .trim_end_matches("°c")
        .trim_end_matches('C')
        .trim_end_matches('c')
        .trim();
    let parsed = stripped.parse::<f64>().ok()?;
    format_temperature_c(parsed)
}

pub(super) fn gpu_vram_ratio(gpu: &Value) -> Option<f64> {
    let used = number(gpu, &["/memory_used", "/vram_used_mb"]);
    let total = number(gpu, &["/memory_total", "/vram_total_mb"]);
    ratio(used, total)
}

pub(super) fn gpu_vram_values(locale: &str, gpu: &Value) -> (String, String) {
    (
        text(locale, gpu, &["/memory_used", "/vram_used_mb"]),
        text(locale, gpu, &["/memory_total", "/vram_total_mb"]),
    )
}

fn gpu_vram_text(context: crate::state::AppContext, gpu: &Value) -> String {
    let (used, total) = gpu_vram_values(&crate::tabs::l10n::locale(context), gpu);
    tt_with(
        context,
        "{used} / {total} MiB",
        &[("used", &used), ("total", &total)],
    )
}

fn storage_capacity_text(locale: &str, used_gib: Option<f64>, total_gib: Option<f64>) -> String {
    let used = used_gib.map(|n| n * BYTES_PER_GIB);
    let total = total_gib.map(|n| n * BYTES_PER_GIB);
    let Some((used, total)) = used.zip(total).filter(|(used, total)| {
        used.is_finite() && *used >= 0.0 && total.is_finite() && *total >= 0.0
    }) else {
        return af_web_core::i18n::translate(locale, "Capacity counters unavailable");
    };
    let amount = |bytes| af_web_core::format::format_decimal_bytes(bytes, locale);
    af_web_core::i18n::translate_with(
        locale,
        "{used} / {total} · {free} free",
        &[
            ("used", &amount(used)),
            ("total", &amount(total)),
            ("free", &amount((total - used).max(0.0))),
        ],
    )
}

pub(super) fn summarize_storage_pool(
    partitions: &[Value],
    selected_mount: &str,
) -> StoragePoolSummary {
    let parsed: Vec<StoragePartitionSummary> = partitions
        .iter()
        .map(|disk| {
            let mount = raw_text(disk, &["/mount_point", "/mount", "/path"]).unwrap_or_default();
            let total_gb = number(disk, &["/total_gb", "/totalGb"])
                .or_else(|| number(disk, &["/total", "/total_bytes"]).map(|n| n / BYTES_PER_GIB));
            let used_gb = number(disk, &["/used_gb", "/usedGb"])
                .or_else(|| number(disk, &["/used", "/used_bytes"]).map(|n| n / BYTES_PER_GIB));
            let usage_pct =
                number(disk, &["/used_pct", "/usage_pct"]).or_else(|| ratio(used_gb, total_gb));
            StoragePartitionSummary {
                row: disk.clone(),
                mount,
                total_gb,
                used_gb,
                usage_pct,
            }
        })
        .collect();
    let mut mounts: Vec<String> = Vec::new();
    for item in &parsed {
        if !item.mount.is_empty() && !mounts.iter().any(|existing| existing == &item.mount) {
            mounts.push(item.mount.clone());
        }
    }
    let effective_mount =
        if !selected_mount.is_empty() && mounts.iter().any(|existing| existing == selected_mount) {
            selected_mount
        } else {
            ""
        };
    let visible: Vec<StoragePartitionSummary> = if effective_mount.is_empty() {
        parsed
    } else {
        parsed
            .into_iter()
            .filter(|item| item.mount == effective_mount)
            .collect()
    };
    let mut total_acc = 0.0;
    let mut used_acc = 0.0;
    let mut has_capacity = false;
    for item in &visible {
        if let (Some(used), Some(total)) = (item.used_gb, item.total_gb) {
            if total.is_finite() && used.is_finite() && total > 0.0 && used >= 0.0 {
                total_acc += total;
                used_acc += used;
                has_capacity = true;
            }
        }
    }
    let total_gb = has_capacity.then_some(total_acc);
    let used_gb = has_capacity.then_some(used_acc);
    StoragePoolSummary {
        mounts,
        visible,
        total_gb,
        used_gb,
        usage_pct: ratio(used_gb, total_gb),
    }
}

#[component]
pub(in crate::tabs::overview) fn StorageGpuTelemetry() -> impl IntoView {
    let context = app();
    let selected_mount = RwSignal::new(String::new());
    let partitions = Memo::new(move |_| {
        context.metrics.with(|v| {
            list(v, &["/disk_partitions", "/disks", "/disk_space"])
                .into_iter()
                .map(telemetry_row::<DiskPartition>)
                .collect::<Vec<_>>()
        })
    });
    let pool = Memo::new(move |_| {
        partitions.with(|rows| summarize_storage_pool(rows, &selected_mount.get()))
    });
    let gpus = Memo::new(move |_| {
        context.metrics.with(|v| {
            list(v, &["/gpus"])
                .into_iter()
                .map(telemetry_row::<GpuMetric>)
                .collect::<Vec<_>>()
        })
    });
    view! {
        <section class="af-v2-panel af-v2-panel--pad af-ov-storage">
            <div class="af-v2-panel-head">
                <div class="af-ov-head-group">
                    <h3>{move || tt(context, "Overview.storagePartitions")}</h3>
                    <Show when=move || pool.with(|summary| !summary.visible.is_empty())>
                        <span class="af-v2-meta">
                            {move || {
                                let count = pool.with(|summary| summary.visible.len());
                                tt_with(
                                    context,
                                    "{count} partitions shown",
                                    &[("count", &count.to_string())],
                                )
                            }}
                        </span>
                    </Show>
                </div>
                <Show when=move || pool.with(|summary| !summary.mounts.is_empty())>
                    <div class="af-v2-tools">
                        <div class="af-v2-select--inline">
                            <label for="overview-storage-partition-filter">
                                {move || tt(context, "Drive")}
                            </label>
                            <select
                                id="overview-storage-partition-filter"
                                data-testid="storage-partition-filter"
                                prop:value=move || {
                                    let current = selected_mount.get();
                                    if pool.with(|summary| {
                                        summary.mounts.iter().any(|m| m == &current)
                                    }) {
                                        current
                                    } else {
                                        String::new()
                                    }
                                }
                                on:change=move |event| selected_mount.set(event_target_value(&event))
                            >
                                <option value="">{move || tt(context, "All Drives")}</option>
                                {move || {
                                    pool.with(|summary| {
                                        summary
                                            .mounts
                                            .iter()
                                            .cloned()
                                            .map(|mount| {
                                                let label = mount.clone();
                                                view! { <option value=mount>{label}</option> }
                                            })
                                            .collect_view()
                                    })
                                }}
                            </select>
                        </div>
                    </div>
                </Show>
            </div>

            <Show when=move || pool.with(|summary| summary.total_gb.is_some())>
                <div class="af-v2-tile af-ov-pool" data-testid="storage-pool-summary">
                    <div class="af-ov-pool-top">
                        <span class="af-ov-pool-label">
                            {move || tt(context, "Storage pool summary")}
                        </span>
                        <span
                            class="af-ov-pool-pct af-ov-num"
                            data-tone=move || storage_usage_tone(pool.with(|summary| summary.usage_pct))
                        >
                            {move || percent(pool.with(|summary| summary.usage_pct))}
                        </span>
                    </div>
                    <Gauge
                        label="Storage pool capacity"
                        value=Signal::derive(move || pool.with(|summary| summary.usage_pct))
                    />
                    <p class="af-ov-pool-cap af-ov-num">
                        {move || {
                            pool.with(|summary| {
                                storage_capacity_text(
                                    &crate::tabs::l10n::locale(context),
                                    summary.used_gb,
                                    summary.total_gb,
                                )
                            })
                        }}
                    </p>
                </div>
            </Show>

            <Show when=move || pool.with(|summary| !summary.visible.is_empty())>
                <div class="af-v2-rows af-ov-storage-rows">
                    {move || {
                        pool.with(|summary| {
                            summary
                                .visible
                                .iter()
                                .map(|entry| {
                                    let disk = entry.row.clone();
                                    let disk_heading = disk.clone();
                                    let used = entry.used_gb;
                                    let total = entry.total_gb;
                                    let usage = entry.usage_pct;
                                    let tone = storage_usage_tone(usage);
                                    view! {
                                        <article
                                            class="af-v2-row af-ov-prow"
                                            data-testid="storage-partition-row"
                                        >
                                            <div class="af-ov-prow-top">
                                                <div class="af-ov-prow-ident">
                                                    <h4 class="af-ov-prow-mount">
                                                        {move || {
                                                            text(
                                                                &crate::tabs::l10n::locale(context),
                                                                &disk_heading,
                                                                &["/mount_point", "/mount", "/path"],
                                                            )
                                                        }}
                                                    </h4>
                                                    <span class="af-ov-prow-dev">
                                                        {move || {
                                                            format!(
                                                                "{} · {}",
                                                                text(
                                                                    &crate::tabs::l10n::locale(context),
                                                                    &disk,
                                                                    &["/device", "/name"],
                                                                ),
                                                                text(
                                                                    &crate::tabs::l10n::locale(context),
                                                                    &disk,
                                                                    &[
                                                                        "/fs_type",
                                                                        "/filesystem",
                                                                        "/file_system",
                                                                    ],
                                                                ),
                                                            )
                                                        }}
                                                    </span>
                                                </div>
                                                <span class="af-ov-prow-pct af-ov-num" data-tone=tone>
                                                    {percent(usage)}
                                                </span>
                                            </div>
                                            <Gauge
                                                label="Partition capacity"
                                                value=Signal::derive(move || usage)
                                            />
                                            <p class="af-ov-prow-cap af-ov-num">
                                                {move || {
                                                    storage_capacity_text(
                                                        &crate::tabs::l10n::locale(context),
                                                        used,
                                                        total,
                                                    )
                                                }}
                                            </p>
                                        </article>
                                    }
                                })
                                .collect_view()
                        })
                    }}
                </div>
            </Show>

            <Show when=move || partitions.with(Vec::is_empty)>
                <EmptyState
                    title="No partition telemetry"
                    description="Mounted volumes appear when reported by the host."
                />
            </Show>
        </section>

        <Show when=move || context.show_gpu.get()>
            <section class="af-v2-panel af-v2-panel--pad af-ov-gpu">
                <div class="af-v2-panel-head">
                    <div class="af-ov-head-group">
                        <h3>{move || tt(context, "Overview.gpuAccelerators")}</h3>
                        <Show when=move || gpus.with(|rows| !rows.is_empty())>
                            <span class="af-v2-meta">
                                {move || {
                                    let count = gpus.with(Vec::len);
                                    if count == 1 {
                                        tt(context, "1 device")
                                    } else {
                                        tt_with(
                                            context,
                                            "{count} devices",
                                            &[("count", &count.to_string())],
                                        )
                                    }
                                }}
                            </span>
                        </Show>
                    </div>
                </div>

                <Show when=move || gpus.with(|rows| !rows.is_empty())>
                    <div class="af-v2-rows af-ov-gpu-rows">
                        {move || {
                            gpus.with(|rows| {
                                rows.iter()
                                    .map(|gpu| {
                                        let usage = number(gpu, &["/usage_pct", "/utilization"]);
                                        let total = number(
                                            gpu,
                                            &["/memory_total", "/vram_total_mb"],
                                        );
                                        let has_vram = total.is_some_and(|n| n > 0.0);
                                        let vram_pct = gpu_vram_ratio(gpu);
                                        let temp_label = gpu_temperature_label(gpu);
                                        let gpu_heading = gpu.clone();
                                        let gpu_vram = gpu.clone();
                                        view! {
                                            <article class="af-v2-row af-ov-prow af-ov-gpu-row">
                                                <div class="af-ov-prow-top">
                                                    <h4 class="af-ov-prow-mount">
                                                        {move || {
                                                            text(
                                                                &crate::tabs::l10n::locale(context),
                                                                &gpu_heading,
                                                                &["/name", "/product"],
                                                            )
                                                        }}
                                                    </h4>
                                                    {temp_label.map(|temp| {
                                                        view! {
                                                            <div class="af-ov-gpu-chips">
                                                                <span class="af-v2-chip af-v2-chip--sm af-ov-num">
                                                                    {temp}
                                                                </span>
                                                            </div>
                                                        }
                                                    })}
                                                </div>
                                                <div class="af-ov-gpu-meters">
                                                    <div class="af-ov-gpu-meter">
                                                        <div class="af-ov-gpu-meter-head">
                                                            <span>{move || tt(context, "Utilization")}</span>
                                                            <b class="af-ov-num">{percent(usage)}</b>
                                                        </div>
                                                        <Gauge
                                                            label="GPU utilization"
                                                            value=Signal::derive(move || usage)
                                                        />
                                                    </div>
                                                    {if has_vram {
                                                        view! {
                                                            <div class="af-ov-gpu-meter">
                                                                <div class="af-ov-gpu-meter-head">
                                                                    <span>{move || tt(context, "VRAM")}</span>
                                                                    <b class="af-ov-num">
                                                                        {move || gpu_vram_text(context, &gpu_vram)}
                                                                    </b>
                                                                </div>
                                                                <Gauge
                                                                    label="GPU VRAM"
                                                                    value=Signal::derive(move || vram_pct)
                                                                />
                                                            </div>
                                                        }
                                                            .into_any()
                                                    } else {
                                                        view! {
                                                            <p class="af-ov-gpu-note">
                                                                {move || {
                                                                    tt(
                                                                        context,
                                                                        "Integrated GPU · shared system memory",
                                                                    )
                                                                }}
                                                            </p>
                                                        }
                                                            .into_any()
                                                    }}
                                                </div>
                                            </article>
                                        }
                                    })
                                    .collect_view()
                            })
                        }}
                    </div>
                </Show>

                <Show when=move || gpus.with(Vec::is_empty)>
                    <EmptyState
                        title="No GPU telemetry reported"
                        description="Dedicated GPU counters require NVML or DRM support. Integrated graphics can share system memory."
                    />
                </Show>
            </section>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn storage_pool_summary_aggregates_all_and_filters_by_mount() {
        let partitions = vec![
            json!({
                "mount_point": "/",
                "device": "/dev/nvme0n1p2",
                "fs_type": "ext4",
                "used_gb": 120.0,
                "total_gb": 400.0
            }),
            json!({
                "mount_point": "/mnt/media",
                "device": "/dev/md0",
                "fs_type": "xfs",
                "used_bytes": 200.0 * 1_073_741_824.0,
                "total_bytes": 1000.0 * 1_073_741_824.0
            }),
        ];

        let all = summarize_storage_pool(&partitions, "");
        assert_eq!(all.mounts, vec!["/".to_string(), "/mnt/media".to_string()]);
        assert_eq!(all.visible.len(), 2);
        assert!((all.total_gb.unwrap() - 1400.0).abs() < 1e-6);
        assert!((all.used_gb.unwrap() - 320.0).abs() < 1e-6);
        assert_eq!(
            storage_capacity_text("en", all.used_gb, all.total_gb),
            "343.6 GB / 1.5 TB · 1.2 TB free"
        );
        assert!((all.usage_pct.unwrap() - (320.0 / 1400.0 * 100.0)).abs() < 1e-4);

        let filtered = summarize_storage_pool(&partitions, "/mnt/media");
        assert_eq!(filtered.visible.len(), 1);
        assert_eq!(filtered.visible[0].mount, "/mnt/media");
        assert!((filtered.total_gb.unwrap() - 1000.0).abs() < 1e-6);
        assert!((filtered.used_gb.unwrap() - 200.0).abs() < 1e-6);
        assert!((filtered.usage_pct.unwrap() - 20.0).abs() < 1e-4);

        let stale = summarize_storage_pool(&partitions, "/mnt/removed");
        assert_eq!(stale.visible.len(), 2);
        assert!((stale.total_gb.unwrap() - 1400.0).abs() < 1e-6);
    }

    #[test]
    fn storage_partition_labels_convert_host_gib_and_keep_missing_counters_distinct() {
        assert_eq!(
            storage_capacity_text("en", Some(24_714.2), Some(106_137.9)),
            "26.5 TB / 114.0 TB · 87.4 TB free"
        );
        assert_eq!(
            storage_capacity_text("fr", Some(695.7), Some(1869.9)),
            "747,0 Go / 2,0 To · 1,3 To libres"
        );
        assert_eq!(
            storage_capacity_text("en", None, Some(100.0)),
            "Capacity counters unavailable"
        );
    }

    #[test]
    fn storage_usage_tone_preserves_existing_thresholds() {
        assert_eq!(storage_usage_tone(None), None);
        assert_eq!(storage_usage_tone(Some(f64::NAN)), None);
        assert_eq!(storage_usage_tone(Some(84.9)), None);
        assert_eq!(storage_usage_tone(Some(85.0)), Some("warn"));
        assert_eq!(storage_usage_tone(Some(94.9)), Some("warn"));
        assert_eq!(storage_usage_tone(Some(95.0)), Some("bad"));
        assert_eq!(storage_usage_tone(Some(100.0)), Some("bad"));
    }

    #[test]
    fn gpu_helpers_format_temperature_and_vram_ratio() {
        let dedicated = json!({
            "name": "NVIDIA RTX 4000 SFF Ada Generation",
            "temp": 54.0,
            "memory_used": 7420,
            "memory_total": 20480
        });
        assert_eq!(gpu_temperature_label(&dedicated).as_deref(), Some("54 °C"));
        assert!((gpu_vram_ratio(&dedicated).unwrap() - (7420.0 / 20480.0 * 100.0)).abs() < 1e-4);
        let (used, total) = gpu_vram_values("en", &dedicated);
        assert_eq!((used.as_str(), total.as_str()), ("7420", "20480"));
        assert_eq!(
            af_web_core::i18n::translate_with(
                "en",
                "{used} / {total} MiB",
                &[("used", &used), ("total", &total)],
            ),
            "7420 / 20480 MiB"
        );

        let fractional = json!({
            "temperature_c": 61.5,
            "vram_used_mb": 1420,
            "vram_total_mb": 6144
        });
        assert_eq!(
            gpu_temperature_label(&fractional).as_deref(),
            Some("61.5 °C")
        );
        assert!((gpu_vram_ratio(&fractional).unwrap() - (1420.0 / 6144.0 * 100.0)).abs() < 1e-4);
        assert_eq!(
            gpu_vram_values("en", &fractional),
            ("1420".to_string(), "6144".to_string())
        );

        let already_formatted = json!({ "temperature": "48 °C" });
        assert_eq!(
            gpu_temperature_label(&already_formatted).as_deref(),
            Some("48 °C")
        );
        let compact_unit = json!({ "temperature": "48.5°c" });
        assert_eq!(
            gpu_temperature_label(&compact_unit).as_deref(),
            Some("48.5 °C")
        );

        let integrated = json!({ "name": "Intel Arc iGPU", "memory_total": 0 });
        assert_eq!(gpu_temperature_label(&integrated), None);
        assert_eq!(gpu_vram_ratio(&integrated), None);
    }

    #[test]
    fn gpu_temperature_rejects_sentinels_and_normalizes_negative_zero() {
        for sentinel in [
            "Unavailable",
            "Unknown",
            "n/a",
            "N/A",
            "—",
            "-",
            "--",
            "",
            "   ",
            "NaN",
            "Unavailable °C",
        ] {
            let gpu = json!({ "temp": sentinel });
            assert_eq!(
                gpu_temperature_label(&gpu),
                None,
                "expected None for sentinel {sentinel:?}"
            );
        }

        assert_eq!(
            gpu_temperature_label(&json!({ "temp": -0.0 })).as_deref(),
            Some("0 °C")
        );
        assert_eq!(
            gpu_temperature_label(&json!({ "temp": -0.04 })).as_deref(),
            Some("0 °C")
        );
        assert_eq!(
            gpu_temperature_label(&json!({ "temp": "-0" })).as_deref(),
            Some("0 °C")
        );
        assert_eq!(
            gpu_temperature_label(&json!({ "temp": "-0.0 °C" })).as_deref(),
            Some("0 °C")
        );
        assert_eq!(
            gpu_temperature_label(&json!({ "temp": -0.1 })).as_deref(),
            Some("-0.1 °C")
        );
        assert_eq!(format_temperature_c(f64::NAN), None);
        assert_eq!(format_temperature_c(f64::INFINITY), None);
    }
}
