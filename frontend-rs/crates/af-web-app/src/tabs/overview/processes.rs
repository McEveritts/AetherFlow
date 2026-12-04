//! Top processes table.
use crate::state::app;
use crate::tabs::l10n::{tt, DataGrid, EmptyState};
use af_web_ui::GridColumn;
use leptos::prelude::*;
use serde_json::Value;

fn process_columns() -> Vec<GridColumn> {
    vec![
        GridColumn::numeric("pid", "PID").narrow(),
        GridColumn::new("name", "Process").wide(),
        GridColumn::numeric("cpu", "CPU %").narrow(),
        GridColumn::numeric("mem", "Memory %"),
    ]
}

#[component]
pub(super) fn TopProcesses(processes: Signal<Vec<Value>>) -> impl IntoView {
    let context = app();
    let has_rows = Memo::new(move |_| processes.with(|rows| !rows.is_empty()));
    view! {
        <section class="af-v2-panel af-v2-panel--pad af-ov-processes">
            <div class="af-v2-panel-head">
                <h3>{move || tt(context, "Overview.topProcesses")}</h3>
            </div>
            // Empty: the same heading-plus-description block as Storage and GPU (B4-3 r5), so
            // the panel no longer shows a bare grid header over "Nothing to show yet". The memo
            // keeps live samples from remounting the grid (and its filter and sort) on every tick.
            <Show
                when=move || has_rows.get()
                fallback=|| view! {
                    <EmptyState
                        title="No process telemetry"
                        description="Running processes appear when reported by the host."
                    />
                }
            >
                <DataGrid
                    label="System processes"
                    rows=processes
                    columns=process_columns()
                />
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::process_columns;
    use af_web_ui::GridWidth;

    #[test]
    fn process_columns_define_keys_and_keep_process_as_only_wide_column() {
        let cols = process_columns();
        let keys: Vec<&str> = cols.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["pid", "name", "cpu", "mem"]);
        assert!(cols[0].numeric && !cols[1].numeric && cols[2].numeric && cols[3].numeric);
        assert_eq!(cols[1].width, GridWidth::Wide);
        assert_eq!(
            cols.iter().filter(|c| c.width == GridWidth::Wide).count(),
            1,
            "Process must remain the sole Wide column for click-for-detail modal behavior"
        );
    }
}
