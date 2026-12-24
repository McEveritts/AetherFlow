//! Storage partitions, pool summary and GPU accelerators.
use super::gauge::Gauge;
use crate::state::app;
use crate::tabs::l10n::{tt, tt_with, EmptyState};
use crate::tabs::overview::telemetry::*;
use af_web_core::models::{DiskPartition, GpuMetric};
use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq)]
struct StoragePoolSummary {
    mounts: Vec<String>,
    visible: Vec<DiskPartition>,
    total_gb: Option<f64>,
    used_gb: Option<f64>,
    usage_pct: Option<f64>,
}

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

fn gpu_vram_text(context: crate::state::AppContext, gpu: &GpuMetric) -> String {
    tt_with(
        context,
        "{used} / {total} MiB",
        &[
            ("used", &format!("{:.0}", gpu.memory_used)),
            ("total", &format!("{:.0}", gpu.memory_total)),
        ],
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

fn summarize_storage_pool(
    partitions: &[DiskPartition],
    selected_mount: &str,
) -> StoragePoolSummary {
    let mut mounts: Vec<String> = Vec::new();
    for disk in partitions {
        if !disk.mount_point.is_empty() && !mounts.contains(&disk.mount_point) {
            mounts.push(disk.mount_point.clone());
        }
    }
    let effective_mount =
        if !selected_mount.is_empty() && mounts.iter().any(|existing| existing == selected_mount) {
            selected_mount
        } else {
            ""
        };
    let visible: Vec<DiskPartition> = partitions
        .iter()
        .filter(|disk| effective_mount.is_empty() || disk.mount_point == effective_mount)
        .cloned()
        .collect();
    let mut total_acc = 0.0;
    let mut used_acc = 0.0;
    for disk in visible.iter().filter(|disk| disk.total_gb > 0.0) {
        total_acc += disk.total_gb;
        used_acc += disk.used_gb;
    }
    let total_gb = (total_acc > 0.0).then_some(total_acc);
    let used_gb = total_gb.map(|_| used_acc);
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
        context.metrics.with(|metrics| {
            metrics
                .as_ref()
                .map(|metrics| metrics.disks.clone())
                .unwrap_or_default()
        })
    });
    let pool = Memo::new(move |_| {
        partitions.with(|rows| summarize_storage_pool(rows, &selected_mount.get()))
    });
    let gpus = Memo::new(move |_| {
        context.metrics.with(|metrics| {
            metrics
                .as_ref()
                .map(|metrics| metrics.gpus.clone())
                .unwrap_or_default()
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
                                .cloned()
                                .map(|disk| {
                                    let mount = disk.mount_point;
                                    let used = Some(disk.used_gb);
                                    let total = Some(disk.total_gb);
                                    let usage = Some(disk.used_pct);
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
                                                            label(
                                                                &crate::tabs::l10n::locale(context),
                                                                &mount,
                                                            )
                                                        }}
                                                    </h4>
                                                    <span class="af-ov-prow-dev">
                                                        {move || {
                                                            let locale =
                                                                crate::tabs::l10n::locale(context);
                                                            format!(
                                                                "{} · {}",
                                                                label(&locale, &disk.device),
                                                                label(&locale, &disk.fs_type),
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
                                    .cloned()
                                    .map(|gpu| {
                                        let usage = Some(gpu.usage_pct);
                                        let has_vram = gpu.memory_total > 0.0;
                                        let vram_pct =
                                            ratio(Some(gpu.memory_used), Some(gpu.memory_total));
                                        let temp_label = format_temperature_c(gpu.temp);
                                        let name = gpu.name.clone();
                                        view! {
                                            <article class="af-v2-row af-ov-prow af-ov-gpu-row">
                                                <div class="af-ov-prow-top">
                                                    <h4 class="af-ov-prow-mount">
                                                        {move || {
                                                            label(
                                                                &crate::tabs::l10n::locale(context),
                                                                &name,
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
                                                                        {move || gpu_vram_text(context, &gpu)}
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

    #[test]
    fn the_pool_adds_up_the_selected_partitions() {
        let disk = |mount: &str, total_gb, used_gb| DiskPartition {
            mount_point: mount.into(),
            total_gb,
            used_gb,
            ..Default::default()
        };
        let disks = [disk("/", 100.0, 40.0), disk("/mnt", 300.0, 60.0)];
        let pool = summarize_storage_pool(&disks, "");
        assert_eq!(pool.mounts, ["/", "/mnt"]);
        assert_eq!((pool.total_gb, pool.usage_pct), (Some(400.0), Some(25.0)));

        let one = summarize_storage_pool(&disks, "/mnt");
        assert_eq!((one.visible.len(), one.usage_pct), (1, Some(20.0)));
        // A drive that is gone selects all of them again.
        assert_eq!(summarize_storage_pool(&disks, "/gone"), pool);

        let unread = summarize_storage_pool(&[disk("/", 0.0, 0.0)], "");
        assert_eq!((unread.total_gb, unread.usage_pct), (None, None));
    }
}
