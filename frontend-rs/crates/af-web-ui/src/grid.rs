use crate::{charts::use_element_size, ui_t, ui_t_with, SearchInput};
use af_web_core::{
    worker::{SearchItem, WorkerRequest, WorkerResponse},
    worker_pool::WorkerPool,
};
use leptos::prelude::*;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicUsize, Ordering},
};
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

/// Localized singular/plural catalog keys for a UI v2 [`DataGrid`] toolbar count.
///
/// Keys may include `{count}` or `{n}` placeholders (both are provided to `ui_t_with`),
/// e.g. `GridCountLabel::new("1 device", "{n} devices")` or
/// `GridCountLabel::new("1 adapter", "{n} adapters")`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridCountLabel {
    pub singular: String,
    pub plural: String,
}

impl GridCountLabel {
    pub fn new(singular: impl Into<String>, plural: impl Into<String>) -> Self {
        Self {
            singular: singular.into(),
            plural: plural.into(),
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
    /// Optional row field holding a v2 status tone (`"ok"`, `"warn"`, `"bad"`, `"idle"`, `"accent"`).
    /// Rendered in UI v2 `DataGrid` as `.af-v2-status[data-tone]` with a `.af-v2-dot`.
    pub status_tone_key: Option<String>,
    /// Optional row field holding muted secondary text shown beside a status label (e.g. `"· 3h ago"`).
    pub status_meta_key: Option<String>,
    /// When true in UI v2 `DataGrid`, renders the cell with `.af-v2-name` (weight 500, primary fg).
    pub primary: bool,
    /// Optional row field holding a device/icon hint (`"server"`, `"laptop"`, `"smartphone"`, `"monitor"`, …).
    pub icon_key: Option<String>,
    /// Optional static icon rendered inside `.af-v2-name` when `icon_key` does not resolve one.
    pub icon: Option<crate::IconName>,
    /// Optional extra CSS class(es) applied to `<th>` and `<td>` (and `<col>` in v1) for responsive styling.
    pub cell_class: Option<String>,
}
impl GridColumn {
    pub fn new(key: &str, label: &str) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            numeric: false,
            format: GridFormat::Text,
            width: GridWidth::Regular,
            status_tone_key: None,
            status_meta_key: None,
            primary: false,
            icon_key: None,
            icon: None,
            cell_class: None,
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
    /// Renders this column in UI v2 `DataGrid` as `.af-v2-status[data-tone]` reading its tone from `tone_key`.
    pub fn status_tone(mut self, tone_key: &str) -> Self {
        self.status_tone_key = Some(tone_key.into());
        self
    }
    /// Renders muted secondary text from `meta_key` beside the status label in UI v2 `DataGrid`.
    pub fn status_meta(mut self, meta_key: &str) -> Self {
        self.status_meta_key = Some(meta_key.into());
        self
    }
    /// Renders this column in UI v2 `DataGrid` with `.af-v2-name` (500 weight, `--af-fg-primary`).
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }
    /// Renders a 16px muted icon inside `.af-v2-name` from a per-row string field (e.g. `"server"`, `"laptop"`, `"smartphone"`, `"monitor"`).
    pub fn icon_from(mut self, icon_key: &str) -> Self {
        self.icon_key = Some(icon_key.into());
        self
    }
    /// Renders a static 16px muted icon inside `.af-v2-name`.
    pub fn icon(mut self, icon: crate::IconName) -> Self {
        self.icon = Some(icon);
        self
    }
    /// Adds extra CSS class(es) to this column's header and body cells (for example responsive hide classes).
    pub fn with_class(mut self, class: &str) -> Self {
        let trimmed = class.trim();
        self.cell_class = (!trimmed.is_empty()).then(|| trimmed.into());
        self
    }
}

fn normalize_v2_status_tone(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "ok" | "success" | "emerald" | "green" | "af-status af-status-ok" => Some("ok"),
        "warn" | "warning" | "amber" | "af-status af-status-warn" => Some("warn"),
        "bad" | "danger" | "error" | "rose" | "red" | "af-status af-status-bad" => Some("bad"),
        "idle" | "muted" | "neutral" | "offline" | "af-status af-status-idle" | "af-tag" => {
            Some("idle")
        }
        "accent" | "info" | "indigo" | "af-tag af-tag-accent" => Some("accent"),
        _ => None,
    }
}

fn resolve_grid_icon(raw: &str) -> Option<crate::IconName> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "server" => Some(crate::IconName::Server),
        "laptop" => Some(crate::IconName::Laptop),
        "smartphone" | "phone" | "mobile" => Some(crate::IconName::Smartphone),
        "monitor" | "desktop" | "workstation" => Some(crate::IconName::Monitor),
        "network" | "interface" | "nic" => Some(crate::IconName::Network),
        "wifi" => Some(crate::IconName::Wifi),
        "globe" => Some(crate::IconName::GlobeArc),
        "key" => Some(crate::IconName::KeyRounded),
        "shield" => Some(crate::IconName::Shield),
        "hard-drive" | "harddrive" | "storage" => Some(crate::IconName::HardDrive),
        "cpu" => Some(crate::IconName::Cpu),
        "cloud" => Some(crate::IconName::Cloud),
        _ => None,
    }
}

fn v2_grid_count_text(count: usize, label: Option<&GridCountLabel>) -> String {
    let count_str = count.to_string();
    if let Some(custom) = label {
        let key = if count == 1 {
            &custom.singular
        } else {
            &custom.plural
        };
        ui_t_with(key, &[("count", &count_str), ("n", &count_str)])
    } else {
        ui_t_with(v2_grid_default_count_key(count), &[("count", &count_str)])
    }
}

/// Catalog key of the default UI v2 toolbar count (no `count_label`).
fn v2_grid_default_count_key(count: usize) -> &'static str {
    if count == 1 {
        "1 row"
    } else {
        "{count} rows"
    }
}

/// Catalog key of the UI v2 `DataGrid` footer hint for selectable rows.
const KBD_HINT_SELECT: &str = "Use {arrows} and {enter} to navigate";
/// Catalog key of the UI v2 `DataGrid` footer hint for read-only rows.
const KBD_HINT_READ_ONLY: &str = "Use {arrows} to navigate";

fn v2_grid_kbd_hint_template(on_select: bool, custom: Option<&str>) -> String {
    let fallback = if on_select {
        KBD_HINT_SELECT
    } else {
        KBD_HINT_READ_ONLY
    };
    ui_t(
        custom
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .unwrap_or(fallback),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HintToken {
    Text(String),
    Arrows,
    Enter,
}

fn tokenize_kbd_hint(template: &str) -> Vec<HintToken> {
    const MARKERS: [(&str, HintToken); 2] = [
        ("{arrows}", HintToken::Arrows),
        ("{enter}", HintToken::Enter),
    ];
    let mut tokens = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        let next = MARKERS
            .iter()
            .filter_map(|(marker, token)| rest.find(marker).map(|pos| (pos, *marker, token)))
            .min_by_key(|(pos, _, _)| *pos);
        let Some((pos, marker, token)) = next else {
            tokens.push(HintToken::Text(rest.to_string()));
            break;
        };
        if pos > 0 {
            tokens.push(HintToken::Text(rest[..pos].to_string()));
        }
        tokens.push(token.clone());
        rest = &rest[pos + marker.len()..];
    }
    tokens
}

/// Renders a localized keyboard-hint template as text with `.af-v2-kbd` keycaps:
/// `{arrows}` becomes the up and down keycaps and `{enter}` the Enter keycap.
/// Pass the translated string, not the catalog key.
pub fn render_kbd_hint(template: &str) -> AnyView {
    let parts: Vec<AnyView> = tokenize_kbd_hint(template)
        .into_iter()
        .map(|token| match token {
            HintToken::Text(text) => text.into_any(),
            HintToken::Arrows => view! {
                <kbd class="af-v2-kbd">"↑"</kbd>
                " "
                <kbd class="af-v2-kbd">"↓"</kbd>
            }
            .into_any(),
            HintToken::Enter => view! { <kbd class="af-v2-kbd">"Enter"</kbd> }.into_any(),
        })
        .collect();
    view! { <span>{parts}</span> }.into_any()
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

/// Returns `true` when a non-interactive cell should wrap its display text in
/// an unstyled `<span class="af-grid-label">` hook (invisible on v1 pages,
/// allowing v2 themes to style content-hugging chips inside `<td>`).
pub fn cell_uses_label_span(column: &GridColumn, empty: bool) -> bool {
    column.format == GridFormat::Label && !empty
}

/// A [`GridFormat::Text`] cell that holds a timestamp, split into date and
/// time so v2 themes can stack them on narrow screens. The three spans are
/// unstyled inline text, so v1 pages and the cell's text are unchanged.
///
/// `shown` is the cell's [`cell_display`] text, which the row renderer has
/// already formatted; it is split rather than formatted again, and the parts
/// always join to exactly `shown`.
pub fn cell_timestamp_parts(
    row: &Value,
    column: &GridColumn,
    shown: &str,
    locale: &str,
) -> Option<af_web_core::format::TimestampParts> {
    if column.format != GridFormat::Text {
        return None;
    }
    match row.get(&column.key) {
        Some(Value::String(text)) => {
            af_web_core::format::split_formatted_timestamp(text, shown, locale)
        }
        _ => None,
    }
}

/// The date, separator and time spans of a split timestamp cell, with no
/// whitespace between them, so the cell's text is exactly the joined string.
fn timestamp_spans(parts: af_web_core::format::TimestampParts) -> impl IntoView {
    view! { <span class="af-grid-stamp-date">{parts.date}</span><span class="af-grid-stamp-sep">{parts.separator}</span><span class="af-grid-stamp-time">{parts.time}</span> }
}

/// Raw stored value exposed as `data-grid-raw` on [`GridFormat::Label`] cells so
/// theme/page CSS can tone semantic values (e.g. play methods) without changing
/// cell text or v1 styling. Every `<col>`, `<th>`, and `<td>` in [`DataGrid`]
/// also emits `data-grid-col="{key}"`.
///
/// `raw` is the cell's stored text ([`cell_text`]), which the row renderer has
/// already computed for the `title` attribute.
pub fn cell_raw_attr(raw: &str, column: &GridColumn) -> Option<String> {
    if column.format != GridFormat::Label || raw.is_empty() {
        return None;
    }
    Some(raw.to_owned())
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
        if let Some(meta_key) = &column.status_meta_key {
            let meta = cell_text(row, meta_key);
            if !meta.is_empty() {
                terms.push(meta);
            }
        }
        if let Some(key) = column.key.strip_suffix("_label") {
            if row.get(key).is_some() {
                terms.push(cell_text(row, key));
            }
        }
    }
    terms.join(" ")
}

/// The row's identity under `field`: its trimmed text, or `None` when the row
/// has no usable value there.
fn grid_row_key_value(row: &Value, field: &str) -> Option<String> {
    let text = cell_text(row, field);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// One unique key per row, in row order. A row without a value under `field`
/// falls back to its position (`idx:3`), which behaves like an unkeyed grid for
/// that row; a repeated value gets an occurrence suffix.
fn grid_row_keys(rows: &[Value], field: &str) -> Vec<String> {
    let mut used = HashSet::with_capacity(rows.len());
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let base = grid_row_key_value(row, field).unwrap_or_else(|| format!("idx:{index}"));
            let mut key = base.clone();
            let mut occurrence = 1usize;
            while !used.insert(key.clone()) {
                occurrence += 1;
                key = format!("{base}#{occurrence}");
            }
            key
        })
        .collect()
}

/// Where the active row of a keyed grid is: the tracked key while it is still
/// listed, otherwise whatever now sits at its last position.
fn resolve_active_row(
    keys: &[String],
    tracked: Option<&str>,
    last_index: usize,
) -> Option<(usize, String)> {
    let last = keys.len().checked_sub(1)?;
    let index = tracked
        .and_then(|tracked| keys.iter().position(|key| key == tracked))
        .unwrap_or_else(|| last_index.min(last));
    Some((index, keys[index].clone()))
}

/// The DOM id of a keyed row. Every byte outside `[A-Za-z0-9-]` is written as
/// `_xx_`, so distinct keys never share an id.
fn keyed_row_dom_id(grid_id: usize, key: &str) -> String {
    let mut id = format!("af-grid-{grid_id}-row-k-");
    for byte in key.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' {
            id.push(char::from(byte));
        } else {
            id.push_str(&format!("_{byte:02x}_"));
        }
    }
    id
}

/// The body cells of one UI v2 `DataGrid` row.
fn v2_grid_cells(
    row: &Value,
    columns: Vec<GridColumn>,
    locale: &str,
    selectable: bool,
    cell_detail: RwSignal<(String, String)>,
    cell_open: RwSignal<bool>,
) -> Vec<AnyView> {
    columns
        .into_iter()
        .enumerate()
        .map(|(col_index, column)| {
            let shown = cell_display(row, &column, locale);
            let empty = shown.is_empty();
            let value = if empty {
                af_web_core::format::EMPTY_VALUE.to_owned()
            } else {
                shown
            };
            let resolved_icon = column
                .icon_key
                .as_deref()
                .and_then(|k| resolve_grid_icon(&cell_text(row, k)))
                .or(column.icon);
            let status_tone = (!empty)
                .then_some(column.status_tone_key.as_deref())
                .flatten()
                .and_then(|k| normalize_v2_status_tone(&cell_text(row, k)));
            let status_meta = column
                .status_meta_key
                .as_deref()
                .map(|k| cell_text(row, k))
                .filter(|m| !m.trim().is_empty());

            let mut td_class = String::from("af-v2-grid-td");
            if column.numeric {
                td_class.push_str(" af-v2-num");
            }
            if empty {
                td_class.push_str(" af-grid-empty-cell");
            }
            if let Some(extra) = &column.cell_class {
                td_class.push(' ');
                td_class.push_str(extra);
            }

            let body = if col_index == 0 && selectable {
                let name = format!("{} · {}", ui_t("Details"), value);
                view! {
                    <button type="button" class="af-grid-detail" aria-label=name>
                        {resolved_icon.map(|icon_name| view! { <crate::Icon name=icon_name /> })}
                        <span class="truncate">{value}</span>
                        <span aria-hidden="true">"›"</span>
                    </button>
                }
                .into_any()
            } else if let Some(tone) = status_tone {
                view! {
                    <span class="af-v2-status" data-tone=tone>
                        <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                        <span class="min-w-0 truncate">{value}</span>
                        {status_meta.map(|meta| view! {
                            <span class="af-v2-status-meta">{meta}</span>
                        })}
                    </span>
                }
                .into_any()
            } else if !empty && (column.primary || resolved_icon.is_some()) {
                view! {
                    <span class="af-v2-name">
                        {resolved_icon.map(|icon_name| view! { <crate::Icon name=icon_name /> })}
                        <span class="min-w-0 truncate">{value}</span>
                    </span>
                }
                .into_any()
            } else if !selectable && !empty && column.width == GridWidth::Wide {
                let detail = (column.label.clone(), value.clone());
                view! {
                    <button
                        type="button"
                        class="af-grid-value truncate"
                        aria-haspopup="dialog"
                        on:click=move |_| { cell_detail.set(detail.clone()); cell_open.set(true); }
                    >{value}</button>
                }
                .into_any()
            } else {
                value.into_any()
            };
            view! {
                <td role="gridcell" class=td_class title=cell_text(row, &column.key)>
                    {body}
                </td>
            }
            .into_any()
        })
        .collect()
}

/// The empty state with its heading at `level`, otherwise shaped like
/// [`crate::EmptyState`].
fn grid_empty_heading(level: u8, title: Signal<String>) -> AnyView {
    let text = move || ui_t(&title.get());
    let heading = match level {
        4 => view! { <h4 class="text-sm font-medium">{text}</h4> }.into_any(),
        6 => view! { <h6 class="text-sm font-medium">{text}</h6> }.into_any(),
        _ => view! { <h5 class="text-sm font-medium">{text}</h5> }.into_any(),
    };
    view! { <div class="af-empty py-6 min-w-0 max-w-full">{heading}</div> }.into_any()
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

/// A page opts a grid into narrow-width behaviour from CSS, by setting
/// `--af-grid-adapt: 1` on `.af-grid`: rows stack into label/value cards when
/// the table would scroll sideways, and values that are cut short are marked
/// `data-clipped`. Every other grid keeps its markup and behaviour.
fn grid_adapts(viewport: &web_sys::Element) -> bool {
    web_sys::window()
        .and_then(|window| window.get_computed_style(viewport).ok().flatten())
        .and_then(|style| style.get_property_value("--af-grid-adapt").ok())
        .is_some_and(|value| value.trim() == "1")
}

/// Whether a container this wide is too narrow for the table's columns.
fn grid_stacks(width: f64, columns_len: usize) -> bool {
    width < grid_min_width(columns_len) as f64
}

/// Whether a stacked card gives this cell the whole row: the first column names
/// the card, and longer text does not fit half of a phone.
fn card_cell_spans(index: usize, width: GridWidth) -> bool {
    index == 0 || matches!(width, GridWidth::Medium | GridWidth::Wide)
}

/// Marks each value that is cut short, so the page can draw its cue on those only.
fn mark_clipped_values(viewport: &web_sys::Element) {
    let Ok(values) = viewport.query_selector_all(".af-grid-value") else {
        return;
    };
    for index in 0..values.length() {
        let Some(value) = values
            .item(index)
            .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
        else {
            continue;
        };
        let _ = if value.scroll_width() > value.client_width() {
            value.set_attribute("data-clipped", "")
        } else {
            value.remove_attribute("data-clipped")
        };
    }
}

/// Page-supplied content for one body cell: `(column key, row)` returns the view
/// that replaces the default text (a switch, a status chip), or `None` to keep
/// the default cell. A control placed here stops its own click from reaching the
/// row, so it does not also activate it.
pub type GridCellView = Callback<(String, Value), Option<AnyView>>;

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
    fn an_opted_in_grid_stacks_exactly_when_it_would_scroll_sideways() {
        for columns in [3, 5, 6] {
            let fit = grid_min_width(columns) as f64;
            assert!(grid_stacks(fit - 1.0, columns));
            assert!(!grid_stacks(fit, columns));
        }
        // A phone panel stacks even the narrowest table.
        assert!(grid_stacks(356.0, 1));
        assert!(card_cell_spans(0, GridWidth::Narrow));
        assert!(card_cell_spans(2, GridWidth::Wide));
        assert!(card_cell_spans(1, GridWidth::Medium));
        assert!(!card_cell_spans(1, GridWidth::Narrow));
        assert!(!card_cell_spans(3, GridWidth::Regular));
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
    #[test]
    fn timestamp_text_cells_split_into_date_and_time_spans() {
        let row = serde_json::json!({
            "startedAt": "2026-11-28T18:26:21Z",
            "itemName": "The Silent Meridian",
            "event": "2026-11-28T18:26:21Z",
            "watchedSecs": 4320,
            "missing": null,
        });
        let started = GridColumn::new("startedAt", "Started");
        let shown = cell_display(&row, &started, "en");
        let parts = cell_timestamp_parts(&row, &started, &shown, "en").expect("timestamp parts");
        assert_eq!(
            format!("{}{}{}", parts.date, parts.separator, parts.time),
            shown
        );
        assert_eq!(
            parts,
            af_web_core::format::TimestampParts {
                date: "2026-11-28".into(),
                separator: " ".into(),
                time: "18:26 UTC".into(),
            }
        );
        // Text that is not the stamp's own formatted form never splits, so a
        // cell can only ever show `shown` itself.
        assert_eq!(
            cell_timestamp_parts(&row, &started, "Nov 28 18:26 UTC", "en"),
            None
        );
        assert_eq!(
            cell_timestamp_parts(
                &row,
                &GridColumn::new("itemName", "Media title"),
                &shown,
                "en"
            ),
            None
        );
        assert_eq!(
            cell_timestamp_parts(&row, &GridColumn::label("event", "Event"), &shown, "en"),
            None
        );
        assert_eq!(
            cell_timestamp_parts(
                &row,
                &GridColumn::duration("watchedSecs", "Watched"),
                &shown,
                "en"
            ),
            None
        );
        assert_eq!(
            cell_timestamp_parts(&row, &GridColumn::new("missing", "Missing"), &shown, "en"),
            None
        );
    }

    #[test]
    fn timestamp_spans_add_no_whitespace_between_the_parts() {
        let view = timestamp_spans(af_web_core::format::TimestampParts {
            date: "Dec 4".into(),
            separator: ", ".into(),
            time: "9:44 AM".into(),
        });
        // HTML rendering needs Leptos's `ssr` feature, so read the view's
        // shape instead: any whitespace text node the macro emitted would be
        // an extra member of the top-level tuple.
        let shape = std::any::type_name_of_val(&view);
        let members = shape
            .strip_prefix("leptos::into_view::View<(")
            .and_then(|rest| rest.strip_suffix(")>"))
            .unwrap_or_else(|| panic!("unexpected view shape: {shape}"));
        let mut depth = 0usize;
        let mut start = 0;
        let mut nodes = Vec::new();
        for (index, c) in members.char_indices() {
            match c {
                '<' | '(' => depth += 1,
                '>' | ')' => depth -= 1,
                ',' if depth == 0 => {
                    nodes.push(members[start..index].trim());
                    start = index + 1;
                }
                _ => {}
            }
        }
        nodes.push(members[start..].trim());
        assert_eq!(nodes.len(), 3, "{shape}");
        for node in nodes {
            assert!(
                node.contains("HtmlElement<tachys::html::element::elements::Span,")
                    && node.ends_with("(alloc::string::String,)>"),
                "{node}"
            );
        }
    }

    #[test]
    fn label_columns_expose_raw_values_for_styling_hooks() {
        let row = serde_json::json!({
            "playMethod": "transcode",
            "policyStatus": "tracked",
            "emptyLabel": null,
            "itemName": "The Silent Meridian",
            "watchedSecs": 4320,
            "size": 1024,
        });
        let raw_attr = |column: GridColumn| cell_raw_attr(&cell_text(&row, &column.key), &column);
        assert_eq!(
            raw_attr(GridColumn::label("playMethod", "Play method")),
            Some("transcode".to_string())
        );
        assert_eq!(
            raw_attr(GridColumn::label("policyStatus", "Policy")),
            Some("tracked".to_string())
        );
        assert_eq!(raw_attr(GridColumn::label("emptyLabel", "Empty")), None);
        assert_eq!(raw_attr(GridColumn::new("itemName", "Media title")), None);
        assert_eq!(
            raw_attr(GridColumn::duration("watchedSecs", "Watched")),
            None
        );
        assert_eq!(raw_attr(GridColumn::bytes("size", "Size")), None);
        assert!(cell_uses_label_span(
            &GridColumn::label("playMethod", "Play method"),
            false
        ));
        assert!(!cell_uses_label_span(
            &GridColumn::label("playMethod", "Play method"),
            true
        ));
        assert!(!cell_uses_label_span(
            &GridColumn::new("itemName", "Media title"),
            false
        ));
    }

    #[test]
    fn v2_grid_helpers_normalize_tones_icons_counts_and_kbd_hints() {
        assert_eq!(normalize_v2_status_tone("ok"), Some("ok"));
        assert_eq!(
            normalize_v2_status_tone("af-status af-status-ok"),
            Some("ok")
        );
        assert_eq!(normalize_v2_status_tone("warn"), Some("warn"));
        assert_eq!(
            normalize_v2_status_tone("af-status af-status-bad"),
            Some("bad")
        );
        assert_eq!(normalize_v2_status_tone("idle"), Some("idle"));
        assert_eq!(normalize_v2_status_tone("af-tag"), Some("idle"));
        assert_eq!(normalize_v2_status_tone("accent"), Some("accent"));
        assert_eq!(normalize_v2_status_tone(""), None);

        assert_eq!(resolve_grid_icon("server"), Some(crate::IconName::Server));
        assert_eq!(resolve_grid_icon("laptop"), Some(crate::IconName::Laptop));
        assert_eq!(
            resolve_grid_icon("phone"),
            Some(crate::IconName::Smartphone)
        );
        assert_eq!(resolve_grid_icon("unknown"), None);

        Owner::new().with(|| {
            assert_eq!(v2_grid_default_count_key(1), "1 row");
            assert_eq!(v2_grid_default_count_key(0), "{count} rows");
            assert_eq!(v2_grid_default_count_key(4), "{count} rows");
            assert_eq!(v2_grid_count_text(1, None), "1 row");
            assert_eq!(v2_grid_count_text(4, None), "4 rows");
            let devices = GridCountLabel::new("1 device", "{n} devices");
            assert_eq!(v2_grid_count_text(1, Some(&devices)), "1 device");
            assert_eq!(v2_grid_count_text(4, Some(&devices)), "4 devices");
            let adapters = GridCountLabel::new("1 adapter", "{count} adapters");
            assert_eq!(v2_grid_count_text(3, Some(&adapters)), "3 adapters");

            assert_eq!(
                v2_grid_kbd_hint_template(false, None),
                "Use {arrows} to navigate"
            );
            assert_eq!(
                v2_grid_kbd_hint_template(true, Some("  ")),
                "Use {arrows} and {enter} to navigate"
            );
        });

        assert_eq!(
            tokenize_kbd_hint("Use {arrows} and {enter} on Enterprise"),
            vec![
                HintToken::Text("Use ".into()),
                HintToken::Arrows,
                HintToken::Text(" and ".into()),
                HintToken::Enter,
                HintToken::Text(" on Enterprise".into()),
            ]
        );
        // Keycaps come from the tokens alone, never from words in a translation.
        assert_eq!(
            tokenize_kbd_hint("{enter}: Eingabe"),
            vec![HintToken::Enter, HintToken::Text(": Eingabe".into())]
        );
        assert_eq!(tokenize_kbd_hint(""), Vec::new());
    }

    fn named_rows(names: &[&str]) -> Vec<Value> {
        names
            .iter()
            .map(|name| serde_json::json!({ "id": name }))
            .collect()
    }

    #[test]
    fn row_keys_are_unique_and_fall_back_to_position() {
        let rows = vec![
            serde_json::json!({"id": " nova "}),
            serde_json::json!({"id": ""}),
            serde_json::json!({"other": 1}),
            serde_json::json!({"id": "nova"}),
            serde_json::json!({"id": 7}),
            serde_json::json!({"id": "nova#2"}),
        ];
        assert_eq!(
            grid_row_keys(&rows, "id"),
            ["nova", "idx:1", "idx:2", "nova#2", "7", "nova#2#2"]
        );
        assert!(grid_row_keys(&[], "id").is_empty());
    }

    #[test]
    fn the_active_row_follows_its_key_across_reorders_inserts_and_removals() {
        let before = grid_row_keys(&named_rows(&["nova", "vega", "lyra"]), "id");
        // Nothing reached yet: the first row is active.
        assert_eq!(
            resolve_active_row(&before, None, 0),
            Some((0, "nova".into()))
        );
        // A reorder moves the index, not the record.
        let after = grid_row_keys(&named_rows(&["vega", "nova", "lyra"]), "id");
        assert_eq!(
            resolve_active_row(&after, Some("nova"), 0),
            Some((1, "nova".into()))
        );
        let inserted = grid_row_keys(&named_rows(&["atlas", "vega", "nova"]), "id");
        assert_eq!(
            resolve_active_row(&inserted, Some("nova"), 1),
            Some((2, "nova".into()))
        );
        // A removed record hands over to whatever now sits at its position.
        let removed = grid_row_keys(&named_rows(&["vega", "lyra"]), "id");
        assert_eq!(
            resolve_active_row(&removed, Some("nova"), 1),
            Some((1, "lyra".into()))
        );
        assert_eq!(
            resolve_active_row(&removed, Some("nova"), 9),
            Some((1, "lyra".into()))
        );
        assert_eq!(resolve_active_row(&[], Some("nova"), 1), None);
    }

    #[test]
    fn keyed_row_ids_are_safe_and_never_collide() {
        assert_eq!(keyed_row_dom_id(3, "n1-abc"), "af-grid-3-row-k-n1-abc");
        let keys = ["a b", "a_b", "a:b", "a_20_b", "idx:1", "nodekey:+/=", "é"];
        let ids: HashSet<_> = keys.iter().map(|key| keyed_row_dom_id(1, key)).collect();
        assert_eq!(ids.len(), keys.len());
        assert!(ids.iter().all(|id| id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')));
    }

    #[test]
    fn data_grid_v1_defaults_stay_off_and_v2_column_builders_and_search_index_compose() {
        let col = GridColumn::new("node", "Node")
            .medium()
            .primary()
            .icon_from("device_icon")
            .icon(crate::IconName::Server)
            .with_class("af-net-ts-col-node");
        assert!(col.primary);
        assert_eq!(col.icon_key.as_deref(), Some("device_icon"));
        assert_eq!(col.icon, Some(crate::IconName::Server));
        assert_eq!(col.cell_class.as_deref(), Some("af-net-ts-col-node"));
        assert_eq!(col.status_tone_key, None);
        assert_eq!(col.status_meta_key, None);

        let status_col = GridColumn::new("status", "Status")
            .status_tone("tone")
            .status_meta("status_meta");
        assert_eq!(status_col.status_tone_key.as_deref(), Some("tone"));
        assert_eq!(status_col.status_meta_key.as_deref(), Some("status_meta"));

        let row = serde_json::json!({
            "node": "alex-laptop",
            "status": "Offline",
            "tone": "idle",
            "status_meta": "· 3h ago",
        });
        let indexed = grid_search_text(&row, &[col.clone(), status_col.clone()], "en");
        assert!(indexed.contains("alex-laptop"), "{indexed}");
        assert!(indexed.contains("Offline"), "{indexed}");
        assert!(indexed.contains("3h ago"), "{indexed}");

        Owner::new().with(|| {
            let v1_props = DataGridProps::builder()
                .columns(vec![col.clone(), status_col.clone()])
                .rows(vec![row.clone()])
                .label("Tailscale mesh peers")
                .build();
            assert!(!v1_props.v2);
            assert!(v1_props.searchable);
            assert!(v1_props.count_label.is_none());
            assert!(v1_props.search_placeholder.is_none());
            assert!(v1_props.show_kbd_footer);
            assert!(v1_props.kbd_hint.is_none());
            assert!(v1_props.row_key.is_none());

            let v2_props = DataGridProps::builder()
                .columns(vec![col, status_col])
                .rows(vec![row])
                .label("Tailscale mesh peers")
                .v2(true)
                .count_label(GridCountLabel::new("1 device", "{n} devices"))
                .search_placeholder("Filter devices")
                .kbd_hint("Use {arrows} to navigate")
                .row_key("row_key")
                .build();
            assert_eq!(v2_props.row_key.as_deref(), Some("row_key"));
            assert!(v2_props.v2);
            assert_eq!(
                v2_props.count_label.map(|s| s.get_untracked()),
                Some(GridCountLabel::new("1 device", "{n} devices"))
            );
            assert_eq!(
                v2_props.search_placeholder.map(|s| s.get_untracked()),
                Some("Filter devices".to_string())
            );
            assert_eq!(
                v2_props.kbd_hint.map(|s| s.get_untracked()),
                Some("Use {arrows} to navigate".to_string())
            );
        });
    }
}
#[component]
pub fn DataGrid(
    #[prop(into)] columns: Signal<Vec<GridColumn>>,
    #[prop(into)] rows: Signal<Vec<Value>>,
    #[prop(optional)] on_select: Option<Callback<Value>>,
    #[prop(optional, into)] label: Signal<String>,
    #[prop(optional, default = true)] searchable: bool,
    #[prop(optional)] v2: bool,
    #[prop(optional, into)] count_label: Option<Signal<GridCountLabel>>,
    #[prop(optional, into)] search_placeholder: Option<Signal<String>>,
    #[prop(optional, default = true)] show_kbd_footer: bool,
    #[prop(optional, into)] kbd_hint: Option<Signal<String>>,
    /// UI v2 only: the row field that identifies a record across refreshes.
    /// Rows are then keyed by it, and the active row, its DOM id,
    /// `aria-activedescendant` and `aria-selected` follow the record rather
    /// than the position.
    #[prop(optional, into)]
    row_key: Option<String>,
    #[prop(optional)] cell_view: Option<GridCellView>,
    /// Heading level (4 to 6) of the empty state, for a grid under a section
    /// heading. Unset keeps [`crate::EmptyState`].
    #[prop(optional)]
    empty_heading_level: u8,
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
    // Re-read whenever the container is measured, once it is in the document.
    // Card stacking belongs to the v1 markup; a `v2` grid never opts in.
    let adapts = Memo::new(move |_| {
        size.track();
        !v2 && viewport.get().is_some_and(|node| grid_adapts(&node))
    });
    let stacked =
        Memo::new(move |_| adapts.get() && grid_stacks(size.get().0, columns.with(Vec::len)));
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
    let row_key = StoredValue::new(
        row_key
            .map(|field| field.trim().to_owned())
            .filter(|field| v2 && !field.is_empty()),
    );
    let keyed = row_key.with_value(Option::is_some);
    // One key per sorted row; empty for an unkeyed grid.
    let keys = Memo::new(move |_| {
        row_key.with_value(|field| match field {
            Some(field) => sorted.with(|rows| grid_row_keys(rows, field)),
            None => Vec::new(),
        })
    });
    // Set once the user reaches a row (focus, arrows or click). Until then the
    // first row stays active, as in an unkeyed grid.
    let tracked_key = RwSignal::new(None::<String>);
    let active_row = Memo::new(move |_| {
        let tracked = tracked_key.get();
        let last_index = focused.get();
        keys.with(|keys| resolve_active_row(keys, tracked.as_deref(), last_index))
    });
    Effect::new(move |_| {
        if keyed {
            // Remember where the tracked row is, so that if it goes away the
            // row taking its place becomes active.
            if let Some((index, key)) = active_row.get() {
                if focused.get_untracked() != index {
                    focused.set(index);
                }
                if tracked_key.with_untracked(|t| t.as_ref().is_some_and(|t| *t != key)) {
                    tracked_key.set(Some(key));
                }
            }
            return;
        }
        let len = sorted.with(Vec::len);
        if len == 0 {
            focused.set(0);
        } else if focused.get_untracked() >= len {
            focused.set(len - 1);
        }
    });
    let window = Memo::new(move |_| {
        let len = sorted.with(Vec::len);
        // Stacked cards have no fixed row height, so every row is drawn.
        if stacked.get() {
            return (0, len);
        }
        let start = ((scroll.get() / 44.0).floor() as usize)
            .saturating_sub(5)
            .min(len);
        let end = (start + (size.get().1 / 44.0).ceil() as usize + 12).min(len);
        (start, end)
    });
    Effect::new(move |_| {
        if !adapts.get() {
            return;
        }
        size.track();
        window.track();
        sorted.track();
        locale.track();
        stacked.track();
        request_animation_frame(move || {
            if let Some(node) = viewport.try_get_untracked().flatten() {
                mark_clipped_values(&node);
            }
        });
    });
    let handle_keydown = move |event: web_sys::KeyboardEvent| {
        let Some(target) = event.target() else {
            return;
        };
        let Some(table) = keyboard_target.get() else {
            return;
        };
        // Delegation is off in this build, so the listener sits on the table;
        // `target` still tells keys on the table from keys on its descendants.
        if &target != table.unchecked_ref::<web_sys::EventTarget>() {
            return;
        }
        let len = sorted.with(Vec::len);
        if len == 0 {
            return;
        }
        let current = if keyed {
            active_row.get_untracked().map_or(0, |(index, _)| index)
        } else {
            focused.get_untracked()
        }
        .min(len - 1);
        let next = match event.key().as_str() {
            "ArrowDown" => (current + 1).min(len - 1),
            "ArrowUp" => current.saturating_sub(1),
            "Home" => 0,
            "End" => len - 1,
            "Enter" if on_select.is_some() => {
                if event.cancelable() {
                    event.prevent_default();
                }
                if let Some(callback) = on_select {
                    if let Some(row) = sorted.with(|rows| rows.get(current).cloned()) {
                        callback.run(row);
                    }
                }
                return;
            }
            _ => return,
        };
        if event.cancelable() {
            event.prevent_default();
        }
        focused.set(next);
        if keyed {
            tracked_key.set(keys.with_untracked(|keys| keys.get(next).cloned()));
        }
        if stacked.get_untracked() {
            // Cards differ in height: let the browser find the row.
            if let Some(row) = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|document| {
                    document.get_element_by_id(&format!("af-grid-{grid_id}-row-{next}"))
                })
            {
                let options = web_sys::ScrollIntoViewOptions::new();
                options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                row.scroll_into_view_with_scroll_into_view_options(&options);
            }
        } else if let Some(node) = viewport.get() {
            let y = next as i32 * 44;
            if y < node.scroll_top() {
                node.set_scroll_top(y);
            } else if y + 88 > node.scroll_top() + node.client_height() {
                node.set_scroll_top(y + 88 - node.client_height());
            }
        }
    };

    if v2 {
        let search_ph = Signal::derive(move || {
            search_placeholder
                .map(|p| p.get())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Grid.filterRows".to_string())
        });
        let row_index_by_key = Memo::new(move |_| {
            keys.with(|keys| {
                keys.iter()
                    .enumerate()
                    .map(|(index, key)| (key.clone(), index))
                    .collect::<HashMap<_, _>>()
            })
        });
        let window_keys = Memo::new(move |_| {
            let (start, end) = window.get();
            keys.with(|keys| {
                keys.get(start..end)
                    .map(<[String]>::to_vec)
                    .unwrap_or_default()
            })
        });
        // A keyed row keeps its `<tr>` while its record is listed; the position
        // and the cells update in place.
        let keyed_row = move |key: String| {
            let dom_id = keyed_row_dom_id(grid_id, &key);
            let index = {
                let key = key.clone();
                Memo::new(move |_| row_index_by_key.with(|map| map.get(&key).copied()))
            };
            let data = Memo::new(move |_| {
                index
                    .get()
                    .and_then(|index| sorted.with(|rows| rows.get(index).cloned()))
            });
            let selected_key = key.clone();
            view! {
                <tr
                    role="row"
                    id=dom_id
                    class="h-11"
                    class:cursor-pointer=on_select.is_some()
                    aria-rowindex=move || index.get().map(|index| index + 2)
                    aria-selected=move || {
                        active_row
                            .with(|active| active.as_ref().is_some_and(|(_, k)| *k == selected_key))
                            .to_string()
                    }
                    on:click=move |_| {
                        if let Some(index) = index.get_untracked() {
                            focused.set(index);
                        }
                        tracked_key.set(Some(key.clone()));
                        if let (Some(callback), Some(row)) = (on_select, data.get_untracked()) {
                            callback.run(row);
                        }
                    }
                >
                    {move || {
                        data.get().map(|row| {
                            v2_grid_cells(
                                &row,
                                columns.get(),
                                &locale.get(),
                                on_select.is_some(),
                                cell_detail,
                                cell_open,
                            )
                        })
                    }}
                </tr>
            }
        };
        let positional_rows = move || {
            let (start, end) = window.get();
            sorted.with(|data| {
                data[start..end]
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(offset, row)| {
                        let index = start + offset;
                        let selected = row.clone();
                        view! {
                            <tr
                                role="row"
                                id=format!("af-grid-{grid_id}-row-{index}")
                                class="h-11"
                                aria-rowindex=index + 2
                                aria-selected=move || (focused.get() == index).to_string()
                                class:cursor-pointer=on_select.is_some()
                                on:click=move |_| {
                                    focused.set(index);
                                    if let Some(callback) = on_select { callback.run(selected.clone()); }
                                }
                            >
                                {v2_grid_cells(
                                    &row,
                                    columns.get(),
                                    &locale.get(),
                                    on_select.is_some(),
                                    cell_detail,
                                    cell_open,
                                )}
                            </tr>
                        }
                    })
                    .collect_view()
            })
        };
        let body_rows = if keyed {
            view! { <For each=move || window_keys.get() key=String::clone children=keyed_row /> }
                .into_any()
        } else {
            positional_rows.into_any()
        };
        return view! {
            <div class="af-grid-host af-v2-grid-host">
                <Show when=move || has_rows.get()>
                    <div class="af-v2-toolbar">
                        <Show when=move || searchable>
                            <SearchInput value=query placeholder=search_ph v2=true />
                        </Show>
                        <span class="af-v2-toolbar-count">
                            {move || {
                                let count = sorted.with(Vec::len);
                                let custom = count_label.map(|l| l.get());
                                v2_grid_count_text(count, custom.as_ref())
                            }}
                        </span>
                    </div>
                </Show>
                <div
                    node_ref=viewport
                    class="af-grid af-v2-grid-scroll obs-scroller max-h-[440px] overflow-auto"
                    on:scroll=move |_| {
                        if let Some(node) = viewport.get() { scroll.set(node.scroll_top() as f64); }
                    }
                >
                    <table
                        node_ref=keyboard_target
                        class="af-v2-grid-table w-full border-separate border-spacing-0"
                        role="grid"
                        aria-label=move || ui_t(&label.get())
                        aria-rowcount=move || sorted.with(Vec::len) + 1
                        aria-activedescendant=move || {
                            let (start, end) = window.get();
                            let in_window = |index: usize| index >= start && index < end;
                            if keyed {
                                return active_row
                                    .get()
                                    .filter(|(index, _)| in_window(*index))
                                    .map(|(_, key)| keyed_row_dom_id(grid_id, &key));
                            }
                            let total = sorted.with(Vec::len);
                            let idx = focused.get();
                            (total > 0 && in_window(idx))
                                .then(|| format!("af-grid-{grid_id}-row-{idx}"))
                        }
                        tabindex="0"
                        on:focus=move |_| {
                            if keyed && tracked_key.with_untracked(Option::is_none) {
                                tracked_key.set(active_row.get_untracked().map(|(_, key)| key));
                            }
                        }
                        on:keydown=handle_keydown
                    >
                        <thead class="sticky top-0 z-10">
                            <tr role="row">{move || columns.get().into_iter().map(|column| {
                                let key = column.key.clone();
                                let sort_key = column.key.clone();
                                let indicator_key = column.key.clone();
                                let mut th_class = String::from("af-v2-grid-th");
                                if column.numeric {
                                    th_class.push_str(" af-v2-num");
                                }
                                if let Some(extra) = &column.cell_class {
                                    th_class.push(' ');
                                    th_class.push_str(extra);
                                }
                                view! {
                                    <th
                                        role="columnheader"
                                        scope="col"
                                        class=th_class
                                        aria-sort=move || {
                                            let (current, descending) = sort.get();
                                            if current != key { "none" } else if descending { "descending" } else { "ascending" }
                                        }
                                    >
                                        <button
                                            type="button"
                                            class="af-v2-grid-sort-btn"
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
                            {body_rows}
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
                <Show when=move || show_kbd_footer && has_rows.get() && !sorted.with(Vec::is_empty)>
                    <div class="af-v2-table-foot af-v2-grid-foot">
                        {move || {
                            let custom = kbd_hint.map(|h| h.get());
                            let template = v2_grid_kbd_hint_template(on_select.is_some(), custom.as_deref());
                            render_kbd_hint(&template)
                        }}
                    </div>
                </Show>
                <Show when=move || on_select.is_none() && columns.with(|cols| cols.iter().any(|column| column.width == GridWidth::Wide))>
                    <crate::Modal open=cell_open title=Signal::derive(move || cell_detail.with(|(label, _)| label.clone()))>
                        <p class="whitespace-pre-wrap break-words">{move || cell_detail.with(|(_, text)| text.clone())}</p>
                    </crate::Modal>
                </Show>
            </div>
        }.into_any();
    }

    view! {
        <div class="min-w-0 max-w-full space-y-3">
            <Show when=move || searchable && has_rows.get()>
                <SearchInput value=query placeholder="Grid.filterRows"/>
            </Show>
            <div
                node_ref=viewport
                class="af-grid obs-scroller max-h-[440px] overflow-auto"
                class:af-grid-stacked=move || stacked.get()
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
                    on:keydown=handle_keydown
                >
                    <colgroup>{move || columns.with(|columns| {
                        column_width_percentages(columns)
                            .into_iter()
                            .zip(columns.iter())
                            // Set as one property on the style object: the dashboard's
                            // `style-src 'self'` policy drops a `style="..."` attribute.
                            .map(|(width, column)| {
                                view! {
                                    <col
                                        data-grid-col=column.key.clone()
                                        style:width=format!("{width:.3}%")
                                    />
                                }
                            })
                            .collect_view()
                    })}</colgroup>
                    <thead class="sticky top-0 z-10">
                        <tr role="row">{move || columns.get().into_iter().map(|column| {
                            let key = column.key.clone();
                            let col_attr = column.key.clone();
                            let sort_key = column.key.clone();
                            let indicator_key = column.key.clone();
                            view! {
                                <th
                                    role="columnheader"
                                    scope="col"
                                    data-grid-col=col_attr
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
                                            // The column's name and width travel with the cell only
                                            // while its row is a card; a table cell carries neither.
                                            let heading = column.label.clone();
                                            let card_label = move || stacked.get().then(|| ui_t(&heading));
                                            let spans = card_cell_spans(col_index, column.width);
                                            let card_span = move || (spans && stacked.get()).then_some("full");
                                            if let Some(body) = cell_view.and_then(|render| render.run((column.key.clone(), row.clone()))) {
                                                // Not truncated, and no raw-value tooltip: the
                                                // content is the page's own control or chip.
                                                return view! {
                                                    <td
                                                        role="gridcell"
                                                        data-grid-col=column.key.clone()
                                                        class="px-3 py-2 af-grid-custom"
                                                        data-grid-label=card_label
                                                        data-grid-span=card_span
                                                    >
                                                        {body}
                                                    </td>
                                                }.into_any();
                                            }
                                            let raw = cell_text(&row, &column.key);
                                            let raw_attr = cell_raw_attr(&raw, &column);
                                            let locale_now = locale.get();
                                            let shown = cell_display(&row, &column, &locale_now);
                                            let empty = shown.is_empty();
                                            let value = if empty { af_web_core::format::EMPTY_VALUE.to_owned() } else { shown };
                                            let body = if col_index == 0 && on_select.is_some() {
                                                let name = format!("{} · {}", ui_t("Details"), value);
                                                let label = match cell_timestamp_parts(&row, &column, &value, &locale_now) { Some(parts) => timestamp_spans(parts).into_any(), None => value.into_any() };
                                                view! { <button type="button" class="af-grid-detail" aria-label=name>
                                                    <span class="truncate">{label}</span><span aria-hidden="true">"›"</span>
                                                </button> }.into_any()
                                            } else if on_select.is_none() && !empty && column.width == GridWidth::Wide {
                                                let detail = (column.label.clone(), value.clone());
                                                view! { <button type="button" class="af-grid-value truncate" aria-haspopup="dialog"
                                                    on:click=move |_| { cell_detail.set(detail.clone()); cell_open.set(true); }
                                                >{value}</button> }.into_any()
                                            } else if cell_uses_label_span(&column, empty) {
                                                view! { <span class="af-grid-label">{value}</span> }.into_any()
                                            } else if let Some(parts) = cell_timestamp_parts(&row, &column, &value, &locale_now) {
                                                timestamp_spans(parts).into_any()
                                            } else {
                                                value.into_any()
                                            };
                                            view! {
                                                <td
                                                    role="gridcell"
                                                    data-grid-col=column.key.clone()
                                                    data-grid-raw=raw_attr
                                                    class="px-3 py-2 truncate"
                                                    class:af-grid-empty-cell=empty
                                                    class:tabular-nums=column.numeric
                                                    title=raw
                                                    data-grid-label=card_label
                                                    data-grid-span=card_span
                                                >
                                                    {body}
                                                </td>
                                            }.into_any()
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
                        {
                            let title = Signal::derive(move || {
                                if has_rows.get() { "Grid.noMatchingRows" } else { "Grid.noRows" }.to_string()
                            });
                            match empty_heading_level {
                                4..=6 => grid_empty_heading(empty_heading_level, title),
                                _ => view! { <crate::EmptyState title /> }.into_any(),
                            }
                        }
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
    }.into_any()
}
