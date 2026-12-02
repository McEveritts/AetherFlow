use crate::{charts::use_element_size, ui_t, ui_t_with, SearchInput};
use af_web_core::{
    worker::{SearchItem, WorkerRequest, WorkerResponse},
    worker_pool::WorkerPool,
};
use leptos::prelude::*;
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

static NEXT_GRID: AtomicUsize = AtomicUsize::new(1);

/// Shared worker-backed filtering for tab cards and virtual ledgers. Empty
/// queries are synchronous; responses to obsolete queries cannot replace data.
pub fn use_worker_rows(
    rows: Signal<Vec<Value>>,
    query: Signal<String>,
    fields: Vec<String>,
) -> RwSignal<Vec<Value>> {
    use_worker_rows_indexed(rows, query, move |row| {
        fields
            .iter()
            .map(|key| cell_text(row, key))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// Worker-backed filtering that indexes each column's raw and displayed text,
/// exactly as `DataGrid` does, so grids built outside this crate search the
/// same values the user sees (for example "1.2 MiB").
pub fn use_grid_rows(
    rows: Signal<Vec<Value>>,
    query: Signal<String>,
    columns: Signal<Vec<GridColumn>>,
) -> RwSignal<Vec<Value>> {
    let locale = crate::primitives::ui_locale();
    use_worker_rows_indexed(rows, query, move |row| {
        columns.with(|cols| grid_search_text(row, cols, &locale.get()))
    })
}

fn use_worker_rows_indexed(
    rows: Signal<Vec<Value>>,
    query: Signal<String>,
    index_row: impl Fn(&Value) -> String + 'static,
) -> RwSignal<Vec<Value>> {
    let filtered = RwSignal::new(Vec::new());
    let pool = StoredValue::new_local(WorkerPool::shared());
    let generation = RwSignal::new(0u64);
    Effect::new(move |_| {
        let rows = rows.get();
        let query = query.get();
        generation.update(|g| *g += 1);
        let ticket = generation.get_untracked();
        if query.trim().is_empty() {
            filtered.set(rows);
            return;
        }
        let items = rows
            .iter()
            .enumerate()
            .map(|(index, row)| SearchItem {
                id: index.to_string(),
                text: index_row(row),
            })
            .collect();
        let pool = pool.get_value();
        let limit = rows.len();
        spawn_local(async move {
            if let WorkerResponse::SearchResults { items } = pool
                .execute(WorkerRequest::FuzzySearch {
                    query,
                    items,
                    limit,
                })
                .await
            {
                if generation.try_get_untracked() == Some(ticket) {
                    filtered.set(
                        items
                            .into_iter()
                            .filter_map(|item| {
                                item.id
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|index| rows.get(index).cloned())
                            })
                            .collect(),
                    );
                }
            }
        });
    });
    filtered
}

/// How a column's values are shown. Sorting always uses the stored value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridFormat {
    /// Text as stored; machine timestamps are shown in the viewer's locale.
    #[default]
    Text,
    /// A byte count, shown in binary units.
    Bytes,
    /// A machine identifier such as `peer_grant_updated`, shown as words.
    Label,
    /// A number of seconds, shown as `1h 12m`.
    Duration,
}

/// A column's share of the table width relative to its neighbours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridWidth {
    /// Identifiers, counts and short codes.
    Narrow,
    #[default]
    Regular,
    /// Names, hostnames and addresses that should not be cut short.
    Medium,
    /// Free text such as messages, paths and descriptions.
    Wide,
}

impl GridWidth {
    fn weight(self) -> f64 {
        match self {
            Self::Narrow => 0.7,
            Self::Regular => 1.0,
            Self::Medium => 1.5,
            Self::Wide => 2.2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GridColumn {
    pub key: String,
    pub label: String,
    pub numeric: bool,
    pub format: GridFormat,
    pub width: GridWidth,
}
impl GridColumn {
    pub fn new(key: &str, label: &str) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            numeric: false,
            format: GridFormat::Text,
            width: GridWidth::Regular,
        }
    }
    pub fn numeric(key: &str, label: &str) -> Self {
        Self {
            numeric: true,
            ..Self::new(key, label)
        }
    }
    /// A numeric byte count, sorted by size and shown as `1.2 GiB`.
    pub fn bytes(key: &str, label: &str) -> Self {
        Self {
            numeric: true,
            format: GridFormat::Bytes,
            ..Self::new(key, label)
        }
    }
    /// A number of seconds, sorted by length and shown as `1h 12m`.
    pub fn duration(key: &str, label: &str) -> Self {
        Self {
            numeric: true,
            format: GridFormat::Duration,
            ..Self::new(key, label)
        }
    }
    /// A machine identifier shown as words (`Peer grant updated`).
    pub fn label(key: &str, label: &str) -> Self {
        Self {
            format: GridFormat::Label,
            ..Self::new(key, label)
        }
    }
    pub fn narrow(mut self) -> Self {
        self.width = GridWidth::Narrow;
        self
    }
    pub fn medium(mut self) -> Self {
        self.width = GridWidth::Medium;
        self
    }
    pub fn wide(mut self) -> Self {
        self.width = GridWidth::Wide;
        self
    }
}

/// Each column's width as a percentage of the table, from its relative weight.
pub fn column_width_percentages(columns: &[GridColumn]) -> Vec<f64> {
    let total: f64 = columns.iter().map(|column| column.width.weight()).sum();
    columns
        .iter()
        .map(|column| column.width.weight() / total * 100.0)
        .collect()
}

/// What a cell shows. The stored value stays available through [`cell_text`]
/// for search, sorting and the full-value tooltip.
pub fn cell_display(row: &Value, column: &GridColumn, locale: &str) -> String {
    match (column.format, row.get(&column.key)) {
        (_, Some(Value::Null) | None) => String::new(),
        (GridFormat::Bytes, Some(value)) => match value.as_f64() {
            Some(bytes) => af_web_core::format::format_bytes(bytes, locale),
            None => cell_text(row, &column.key),
        },
        (GridFormat::Duration, Some(value)) => match value.as_f64() {
            Some(seconds) => af_web_core::format::format_duration_secs(seconds, locale),
            None => cell_text(row, &column.key),
        },
        (GridFormat::Label, Some(Value::String(text))) => {
            af_web_core::format::humanize_identifier(text)
        }
        (_, Some(Value::String(text))) => af_web_core::format::humanize_value(text, locale),
        (_, Some(Value::Bool(flag))) => {
            af_web_core::i18n::translate(locale, if *flag { "Grid.yes" } else { "Grid.no" })
        }
        (_, Some(value)) => value.to_string(),
    }
}
pub fn cell_text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(value) => value.to_string(),
    }
}
fn grid_search_text(row: &Value, columns: &[GridColumn], locale: &str) -> String {
    let mut terms = Vec::with_capacity(columns.len() * 2);
    for column in columns {
        let raw = cell_text(row, &column.key);
        let display = cell_display(row, column, locale);
        if display != raw {
            terms.push(display);
        }
        terms.push(raw);
        if let Some(key) = column.key.strip_suffix("_label") {
            if row.get(key).is_some() {
                terms.push(cell_text(row, key));
            }
        }
    }
    terms.join(" ")
}

/// The width a regular column is designed for, in pixels.
const REGULAR_COLUMN_WIDTH: usize = 136;

/// The narrowest a table gets before it scrolls sideways: one regular column
/// per header. Above this the columns share the container by weight.
pub fn grid_min_width(columns_len: usize) -> usize {
    columns_len.max(4).saturating_mul(REGULAR_COLUMN_WIDTH)
}

/// The width at which every column has its full design width (a narrow column
/// 0.7 of a regular one, a wide column 2.2). A table too narrow to fit scrolls
/// sideways anyway, so it takes this width and no value is cut short.
pub fn grid_comfortable_width(columns: &[GridColumn]) -> usize {
    let weights: f64 = columns.iter().map(|column| column.width.weight()).sum();
    let comfortable = (weights * REGULAR_COLUMN_WIDTH as f64).ceil() as usize;
    comfortable.max(grid_min_width(columns.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_domain_grids_reserve_header_space_and_small_grids_keep_a_floor() {
        assert_eq!(grid_min_width(0), 544);
        assert_eq!(grid_min_width(3), 544);
        for columns in [5, 8, 12] {
            assert!(grid_min_width(columns) >= columns * 136);
            assert!(grid_min_width(columns) > 640);
        }
        assert!(grid_min_width(usize::MAX) >= grid_min_width(16));
    }
    #[test]
    fn cells_preserve_sortable_numbers_and_do_not_show_null_literals() {
        let row = serde_json::json!({"name":"Cluster alpha", "count":12, "empty":null});
        assert_eq!(cell_text(&row, "name"), "Cluster alpha");
        assert_eq!(cell_text(&row, "count"), "12");
        assert_eq!(cell_text(&row, "empty"), "");
        assert_eq!(cell_text(&row, "missing"), "");
        assert!(GridColumn::numeric("count", "Instances").numeric);
    }
    #[test]
    fn cells_show_people_readable_values_and_keep_the_stored_value_for_sorting() {
        let row = serde_json::json!({
            "at": "2025-07-31T18:38:21.316Z",
            "size": 1_073_741_824u64,
            "event": "peer_grant_updated",
            "enabled": true,
            "name": "Cluster alpha",
            "none": null,
        });
        assert_eq!(
            cell_display(&row, &GridColumn::new("at", "Created"), "en"),
            "2025-07-31 18:38 UTC"
        );
        assert_eq!(cell_text(&row, "at"), "2025-07-31T18:38:21.316Z");
        assert_eq!(
            cell_display(&row, &GridColumn::bytes("size", "Size"), "en"),
            "1.0 GiB"
        );
        assert!(GridColumn::bytes("size", "Size").numeric);
        assert_eq!(
            cell_display(
                &serde_json::json!({"watched": 4320}),
                &GridColumn::duration("watched", "Watched"),
                "en"
            ),
            "1h 12m"
        );
        assert_eq!(
            cell_display(&row, &GridColumn::label("event", "Event"), "en"),
            "Peer grant updated"
        );
        assert_eq!(
            cell_display(&row, &GridColumn::new("enabled", "Enabled"), "en"),
            "Yes"
        );
        assert_eq!(
            cell_display(&row, &GridColumn::new("name", "Name"), "en"),
            "Cluster alpha"
        );
        assert_eq!(
            cell_display(&row, &GridColumn::new("none", "None"), "en"),
            ""
        );
        assert_eq!(
            cell_display(&row, &GridColumn::new("missing", "Missing"), "en"),
            ""
        );
    }
    #[test]
    fn a_scrolling_table_gives_every_column_its_design_width() {
        // Backups: a wide name and checksum would squeeze the size column to
        // under 60px at the four-header minimum.
        let backups = [
            GridColumn::new("filename", "Archive").wide(),
            GridColumn::bytes("size", "Bytes").narrow(),
            GridColumn::new("checksum", "SHA-256").wide(),
            GridColumn::new("timestamp", "Created").medium(),
        ];
        assert_eq!(grid_min_width(backups.len()), 544);
        assert_eq!(grid_comfortable_width(&backups), 898);
        let narrow_share = 0.7 / 6.6;
        assert!(grid_comfortable_width(&backups) as f64 * narrow_share >= 95.0);
        // Even columns are already comfortable at the minimum, and narrow-only
        // tables never drop below it.
        let even: Vec<_> = (0..6)
            .map(|n| GridColumn::new(&format!("c{n}"), "C"))
            .collect();
        assert_eq!(grid_comfortable_width(&even), grid_min_width(even.len()));
        let slim = [
            GridColumn::numeric("a", "A").narrow(),
            GridColumn::numeric("b", "B").narrow(),
        ];
        assert_eq!(grid_comfortable_width(&slim), 544);
        assert_eq!(grid_comfortable_width(&[]), 544);
    }
    #[test]
    fn column_widths_follow_their_weights_and_fill_the_table() {
        let columns = [
            GridColumn::numeric("id", "ID").narrow(),
            GridColumn::new("name", "Name"),
            GridColumn::new("message", "Message").wide(),
        ];
        let widths = column_width_percentages(&columns);
        assert!((widths.iter().sum::<f64>() - 100.0).abs() < 1e-9);
        assert!(widths[0] < widths[1] && widths[1] < widths[2]);
        let even =
            column_width_percentages(&[GridColumn::new("a", "A"), GridColumn::new("b", "B")]);
        assert_eq!(even, vec![50.0, 50.0]);
    }
}
#[component]
pub fn DataGrid(
    #[prop(into)] columns: Signal<Vec<GridColumn>>,
    #[prop(into)] rows: Signal<Vec<Value>>,
    #[prop(optional)] on_select: Option<Callback<Value>>,
    #[prop(optional, into)] label: Signal<String>,
    #[prop(optional, default = true)] searchable: bool,
) -> impl IntoView {
    let scroll = RwSignal::new(0.0f64);
    let sort = RwSignal::new((String::new(), false));
    let focused = RwSignal::new(0usize);
    let query = RwSignal::new(String::new());
    let grid_id = NEXT_GRID.fetch_add(1, Ordering::Relaxed);
    let locale = crate::primitives::ui_locale();
    let filtered = use_grid_rows(rows, query.into(), columns);
    let has_rows = Memo::new(move |_| rows.with(|rows| !rows.is_empty()));
    let cell_open = RwSignal::new(false);
    let cell_detail = RwSignal::new((String::new(), String::new()));
    let viewport = NodeRef::<leptos::html::Div>::new();
    let keyboard_target = NodeRef::<leptos::html::Table>::new();
    let size = use_element_size(viewport, (800.0, 440.0));
    let sorted = Memo::new(move |_| {
        let (key, descending) = sort.get();
        let mut data = filtered.get();
        let numeric = columns.with(|columns| {
            columns
                .iter()
                .find(|column| column.key == key)
                .is_some_and(|column| column.numeric)
        });
        if !key.is_empty() {
            data.sort_by(|a, b| {
                let order = if numeric {
                    a[&key]
                        .as_f64()
                        .unwrap_or_default()
                        .total_cmp(&b[&key].as_f64().unwrap_or_default())
                } else {
                    cell_text(a, &key)
                        .to_lowercase()
                        .cmp(&cell_text(b, &key).to_lowercase())
                };
                if descending {
                    order.reverse()
                } else {
                    order
                }
            });
        }
        data
    });
    Effect::new(move |_| {
        let len = sorted.with(Vec::len);
        if len == 0 {
            focused.set(0);
        } else if focused.get_untracked() >= len {
            focused.set(len - 1);
        }
    });
    let window = Memo::new(move |_| {
        let len = sorted.with(Vec::len);
        let start = ((scroll.get() / 44.0).floor() as usize)
            .saturating_sub(5)
            .min(len);
        let end = (start + (size.get().1 / 44.0).ceil() as usize + 12).min(len);
        (start, end)
    });
    view! {
        <div class="min-w-0 max-w-full space-y-3">
            <Show when=move || searchable && has_rows.get()>
                <SearchInput value=query placeholder="Grid.filterRows"/>
            </Show>
            <div
                node_ref=viewport
                class="af-grid obs-scroller max-h-[440px] overflow-auto"
                on:scroll=move |_| {
                    if let Some(node) = viewport.get() { scroll.set(node.scroll_top() as f64); }
                }
            >
                <table
                    node_ref=keyboard_target
                    class=move || format!("w-full text-sm border-separate border-spacing-0 af-grid-cols-{}", columns.with(Vec::len).min(16))
                    style=("--af-grid-comfortable", move || {
                        format!("{}px", columns.with(|columns| grid_comfortable_width(columns)))
                    })
                    role="grid"
                    aria-label=move || ui_t(&label.get())
                    aria-rowcount=move || sorted.with(Vec::len) + 1
                    aria-activedescendant=move || {
                        let total = sorted.with(Vec::len);
                        let idx = focused.get();
                        let (start, end) = window.get();
                        (total > 0 && idx >= start && idx < end)
                            .then(|| format!("af-grid-{grid_id}-row-{idx}"))
                    }
                    tabindex="0"
                    on:keydown=move |event| {
                        let Some(target) = event.target() else { return; };
                        let Some(table) = keyboard_target.get() else { return; };
                        // Delegation leaves currentTarget on the global listener.
                        if &target != table.unchecked_ref::<web_sys::EventTarget>() { return; }
                        let len = sorted.with(Vec::len);
                        if len == 0 { return; }
                        let current = focused.get_untracked().min(len - 1);
                        let next = match event.key().as_str() {
                            "ArrowDown" => (current + 1).min(len - 1),
                            "ArrowUp" => current.saturating_sub(1),
                            "Home" => 0,
                            "End" => len - 1,
                            "Enter" if on_select.is_some() => {
                                if event.cancelable() { event.prevent_default(); }
                                if let Some(callback) = on_select {
                                    if let Some(row) = sorted.with(|rows| rows.get(current).cloned()) {
                                        callback.run(row);
                                    }
                                }
                                return;
                            }
                            _ => return,
                        };
                        if event.cancelable() { event.prevent_default(); }
                        focused.set(next);
                        if let Some(node) = viewport.get() {
                            let y = next as i32 * 44;
                            if y < node.scroll_top() {
                                node.set_scroll_top(y);
                            } else if y + 88 > node.scroll_top() + node.client_height() {
                                node.set_scroll_top(y + 88 - node.client_height());
                            }
                        }
                    }
                >
                    <colgroup>{move || columns.with(|columns| {
                        column_width_percentages(columns)
                            .into_iter()
                            // Set as one property on the style object: the dashboard's
                            // `style-src 'self'` policy drops a `style="..."` attribute.
                            .map(|width| view! { <col style:width=format!("{width:.3}%")/> })
                            .collect_view()
                    })}</colgroup>
                    <thead class="sticky top-0 z-10">
                        <tr role="row">{move || columns.get().into_iter().map(|column| {
                            let key = column.key.clone();
                            let sort_key = column.key.clone();
                            let indicator_key = column.key.clone();
                            view! {
                                <th
                                    role="columnheader"
                                    scope="col"
                                    class="text-left px-3 py-2.5 whitespace-nowrap overflow-hidden text-ellipsis"
                                    aria-sort=move || {
                                        let (current, descending) = sort.get();
                                        if current != key { "none" } else if descending { "descending" } else { "ascending" }
                                    }
                                >
                                    <button
                                        class="flex items-center"
                                        on:click=move |_| sort.update(|(current, descending)| {
                                            if *current == sort_key { *descending = !*descending; }
                                            else { *current = sort_key.clone(); *descending = false; }
                                        })
                                    >
                                        <span class="truncate">{move || ui_t(&column.label)}</span>
                                        <span class="af-grid-sort shrink-0" aria-hidden="true">{move || {
                                            let (current, descending) = sort.get();
                                            if current != indicator_key { "↕" } else if descending { "↓" } else { "↑" }
                                        }}</span>
                                    </button>
                                </th>
                            }
                        }).collect_view()}</tr>
                    </thead>
                    <tbody>
                        <tr role="row" aria-hidden="true" data-grid-spacer="true">
                            <td role="gridcell" colspan=move || columns.with(Vec::len) class="p-0 border-0">
                                <svg width="1" height=move || (window.get().0 * 44).to_string() class="block" aria-hidden="true"></svg>
                            </td>
                        </tr>
                        {move || {
                            let (start, end) = window.get();
                            sorted.with(|data| data[start..end].iter().cloned().enumerate().map(|(offset, row)| {
                                let index = start + offset;
                                let selected = row.clone();
                                view! {
                                    <tr
                                        role="row"
                                        id=format!("af-grid-{grid_id}-row-{index}")
                                        aria-rowindex=index + 2
                                        aria-selected=move || (focused.get() == index).to_string()
                                        class="h-11"
                                        class:cursor-pointer=on_select.is_some()
                                        on:click=move |_| {
                                            focused.set(index);
                                            if let Some(callback) = on_select { callback.run(selected.clone()); }
                                        }
                                    >
                                        {columns.get().into_iter().enumerate().map(|(col_index, column)| {
                                            let shown = cell_display(&row, &column, &locale.get());
                                            let empty = shown.is_empty();
                                            let value = if empty { af_web_core::format::EMPTY_VALUE.to_owned() } else { shown };
                                            let body = if col_index == 0 && on_select.is_some() {
                                                let name = format!("{} · {}", ui_t("Details"), value);
                                                view! { <button type="button" class="af-grid-detail" aria-label=name>
                                                    <span class="truncate">{value}</span><span aria-hidden="true">"›"</span>
                                                </button> }.into_any()
                                            } else if on_select.is_none() && !empty && column.width == GridWidth::Wide {
                                                let detail = (column.label.clone(), value.clone());
                                                view! { <button type="button" class="af-grid-value truncate" aria-haspopup="dialog"
                                                    on:click=move |_| { cell_detail.set(detail.clone()); cell_open.set(true); }
                                                >{value}</button> }.into_any()
                                            } else {
                                                value.into_any()
                                            };
                                            view! {
                                                <td
                                                    role="gridcell"
                                                    class="px-3 py-2 truncate"
                                                    class:af-grid-empty-cell=empty
                                                    class:tabular-nums=column.numeric
                                                    title=cell_text(&row, &column.key)
                                                >
                                                    {body}
                                                </td>
                                            }
                                        }).collect_view()}
                                    </tr>
                                }
                            }).collect_view())
                        }}
                        <tr role="row" aria-hidden="true" data-grid-spacer="true">
                            <td role="gridcell" colspan=move || columns.with(Vec::len) class="p-0 border-0">
                                <svg width="1" height=move || (sorted.with(Vec::len).saturating_sub(window.get().1) * 44).to_string() class="block" aria-hidden="true"></svg>
                            </td>
                        </tr>
                    </tbody>
                </table>
                <Show when=move || sorted.with(Vec::is_empty)>
                    <div class="af-grid-empty">
                        <crate::EmptyState title=Signal::derive(move || {
                            if has_rows.get() { "Grid.noMatchingRows" } else { "Grid.noRows" }.to_string()
                        }) />
                    </div>
                </Show>
            </div>
            <Show when=move || has_rows.get()>
                <p class="text-xs text-slate-400">
                    {move || {
                        let count = sorted.with(Vec::len);
                        ui_t_with(
                            match (on_select.is_some(), count) {
                                (true, 1) => "Grid.footerSummaryOne",
                                (true, _) => "Grid.footerSummary",
                                (false, 1) => "Grid.readOnlyOne",
                                (false, _) => "Grid.readOnly",
                            },
                            &[("count", &count.to_string())],
                        )
                    }}
                </p>
            </Show>
            <Show when=move || on_select.is_none() && columns.with(|cols| cols.iter().any(|column| column.width == GridWidth::Wide))>
                <crate::Modal open=cell_open title=Signal::derive(move || cell_detail.with(|(label, _)| label.clone()))>
                    <p class="whitespace-pre-wrap break-words">{move || cell_detail.with(|(_, text)| text.clone())}</p>
                </crate::Modal>
            </Show>
        </div>
    }
}
