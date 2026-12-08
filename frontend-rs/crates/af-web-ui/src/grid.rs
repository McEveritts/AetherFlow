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
    pub sub_key: Option<String>,
    /// D37 opt-in ([`GridColumn::with_sub_parts`]): the secondary line's two row keys.
    pub sub_parts: Option<(String, String)>,
    /// D43 opt-in ([`GridColumn::sub_out_of_description`]): column 0's detail button doesn't reference the
    /// secondary line in `aria-describedby`.
    pub sub_undescribed: bool,
    pub tone_key: Option<String>,
    pub tone_label_key: Option<String>,
    pub as_chip: bool,
    pub chip_tone_key: Option<String>,
    pub chip_plain_when: Vec<String>,
    pub mono: bool,
    pub faint: bool,
    pub faint_when: Vec<String>,
    pub lead: bool,
    pub align_end: bool,
    pub sort_key: Option<String>,
    pub title_key: Option<String>,
    pub display_key: Option<String>,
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
            sub_key: None,
            sub_parts: None,
            sub_undescribed: false,
            tone_key: None,
            tone_label_key: None,
            as_chip: false,
            chip_tone_key: None,
            chip_plain_when: Vec::new(),
            mono: false,
            faint: false,
            faint_when: Vec::new(),
            lead: false,
            align_end: false,
            sort_key: None,
            title_key: None,
            display_key: None,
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
    /// Shows a secondary faint line under the primary value in the same 44px cell.
    /// Grid filtering indexes the secondary value too.
    pub fn with_sub(mut self, key: &str) -> Self {
        self.sub_key = Some(key.into());
        self
    }
    /// Opt-in (D37): a secondary line built from two row values, `first · second`, with each part and the
    /// separator in its own span inside `.af-grid-sub`, so a page can hide one part in CSS:
    /// `.af-grid-sub-part[data-part="first"]`, `.af-grid-sub-sep`, `.af-grid-sub-part[data-part="second"]`.
    /// A blank part is left out together with the separator; with both blank there is no line. The joined
    /// text is the line's `title`, and grid search indexes both parts. In column 0 the line shows the joined
    /// text. Columns without it render exactly as before.
    pub fn with_sub_parts(mut self, first: &str, second: &str) -> Self {
        self.sub_parts = Some((first.into(), second.into()));
        self
    }
    /// Opt-in (D43): in column 0 the detail button leaves the secondary line out of its `aria-describedby`, for
    /// a page that hides the line at some widths and announces it another way (the `.sr-only` twin after the
    /// button, which the page shows only where the line shows). The line, its id and the twin render as before.
    /// Columns without it render exactly as before.
    pub fn sub_out_of_description(mut self) -> Self {
        self.sub_undescribed = true;
        self
    }
    /// Shows a decorative `.af-v2-dot[data-tone=...]` before the text when the
    /// row's value at `key` is one of `ok`, `warn`, `bad`, or `accent`.
    pub fn with_tone(mut self, key: &str) -> Self {
        self.tone_key = Some(key.into());
        self
    }
    /// Announces a localized tone label (for example `"Warning"` or `"Critical"`)
    /// as screen-reader text and a `title` tooltip next to a [`Self::with_tone`] dot.
    pub fn with_tone_label(mut self, key: &str) -> Self {
        self.tone_label_key = Some(key.into());
        self
    }
    /// Renders non-empty cell values inside an `.af-v2-chip` unless excluded by
    /// [`Self::plain_when`].
    pub fn chip(mut self) -> Self {
        self.as_chip = true;
        self
    }
    /// Enables chip rendering and reads an optional tone (`ok`/`warn`/`bad`/`accent`)
    /// from `key`. Empty or unrecognized values render a neutral chip.
    pub fn with_chip_tone(mut self, key: &str) -> Self {
        self.as_chip = true;
        self.chip_tone_key = Some(key.into());
        self
    }
    /// Renders plain text instead of a chip when the cell's displayed, raw, or
    /// unlocalized base value matches any entry in `values`.
    pub fn plain_when<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.chip_plain_when = values.into_iter().map(Into::into).collect();
        self
    }
    /// Marks the cell for monospace typography (`af-grid-mono`).
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    /// Marks the cell for faint metadata typography (`af-grid-faint`).
    pub fn faint(mut self) -> Self {
        self.faint = true;
        self
    }
    /// Marks the cell faint (`af-grid-faint`) when its displayed, raw, or
    /// unlocalized base value matches any entry in `values`.
    pub fn faint_when<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.faint_when = values.into_iter().map(Into::into).collect();
        self
    }
    /// Marks the cell as primary-weight lead text (`af-grid-lead`).
    pub fn lead(mut self) -> Self {
        self.lead = true;
        self
    }
    /// Right-aligns both the column header and its cells (`af-grid-end`).
    pub fn align_end(mut self) -> Self {
        self.align_end = true;
        self
    }
    /// Sorts this column by another row field instead of `self.key` (for example,
    /// sorting a localized date display column on its raw ISO timestamp).
    /// Defaults to `None` (sorting by `self.key`).
    pub fn sort_by(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.sort_key = (!key.is_empty()).then_some(key);
        self
    }
    /// Reads the cell's `title` tooltip from another row field instead of
    /// `self.key` (for example, a shortened date display column whose tooltip
    /// carries the full timestamp). Defaults to `None` (the title is the raw
    /// value at `self.key`).
    pub fn title_by(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.title_key = (!key.is_empty()).then_some(key);
        self
    }
    /// Reads the cell's displayed text from another row field while keeping
    /// `self.key` for sorting, raw attributes (`data-grid-raw`), and search
    /// indexing (e.g. showing a translated enum label while keeping raw enum CSS hooks).
    pub fn display_by(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.display_key = (!key.is_empty()).then_some(key);
        self
    }
}

fn normalize_v2_tone(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ok" => Some("ok"),
        "warn" => Some("warn"),
        "bad" => Some("bad"),
        "accent" => Some("accent"),
        _ => None,
    }
}

fn cell_matches_any(
    row: &Value,
    column: &GridColumn,
    displayed: &str,
    candidates: &[String],
) -> bool {
    if candidates.is_empty() {
        return false;
    }
    let raw = cell_text(row, &column.key);
    let base = column
        .key
        .strip_suffix("_label")
        .filter(|base| row.get(*base).is_some())
        .map(|base| cell_text(row, base));
    candidates.iter().any(|candidate| {
        candidate == displayed
            || candidate.as_str() == raw
            || base.as_deref() == Some(candidate.as_str())
    })
}

/// The cell's `title` tooltip: the value at [`GridColumn::title_by`]'s key when
/// that is set and non-blank, otherwise the raw value at `column.key`.
pub fn cell_title(row: &Value, column: &GridColumn) -> String {
    column
        .title_key
        .as_deref()
        .map(|key| cell_text(row, key))
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| cell_text(row, &column.key))
}

/// The two parts of a [`GridColumn::with_sub_parts`] line, each humanized and trimmed (either may be blank).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridSubParts {
    pub first: String,
    pub second: String,
}

impl GridSubParts {
    /// `first · second`, or the non-blank part alone.
    pub fn text(&self) -> String {
        match (self.first.is_empty(), self.second.is_empty()) {
            (false, false) => format!("{} · {}", self.first, self.second),
            (false, true) => self.first.clone(),
            _ => self.second.clone(),
        }
    }
}

/// The parts of a [`GridColumn::with_sub_parts`] line; `None` without the opt-in or when both parts are blank.
pub fn cell_sub_parts(row: &Value, column: &GridColumn, locale: &str) -> Option<GridSubParts> {
    let (first, second) = column.sub_parts.as_ref()?;
    let part = |key: &str| {
        let raw = cell_text(row, key);
        let raw = raw.trim();
        if raw.is_empty() {
            String::new()
        } else {
            af_web_core::format::humanize_value(raw, locale)
        }
    };
    let parts = GridSubParts {
        first: part(first),
        second: part(second),
    };
    (!parts.first.is_empty() || !parts.second.is_empty()).then_some(parts)
}

/// One span of a [`GridColumn::with_sub_parts`] line: a part (`data-part` = `first` / `second`) or the separator.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GridSubSegment {
    class: &'static str,
    part: Option<&'static str>,
    text: String,
}

/// The spans of a [`GridColumn::with_sub_parts`] line: one per non-blank part, and the separator only between two.
fn grid_sub_segments(parts: GridSubParts) -> Vec<GridSubSegment> {
    let GridSubParts { first, second } = parts;
    let both = !first.is_empty() && !second.is_empty();
    let part = |name: &'static str, text: String| GridSubSegment {
        class: "af-grid-sub-part",
        part: Some(name),
        text,
    };
    let mut segments = Vec::with_capacity(3);
    if !first.is_empty() {
        segments.push(part("first", first));
    }
    if both {
        segments.push(GridSubSegment {
            class: "af-grid-sub-sep",
            part: None,
            text: " · ".into(),
        });
    }
    if !second.is_empty() {
        segments.push(part("second", second));
    }
    segments
}

/// The content of the `.af-grid-sub` span: the plain text as before, or with [`GridColumn::with_sub_parts`] the
/// spans from [`grid_sub_segments`].
fn grid_sub_body(sub_text: String, parts: Option<GridSubParts>) -> impl IntoView {
    match parts {
        None => leptos::either::Either::Left(sub_text),
        Some(parts) => leptos::either::Either::Right(
            grid_sub_segments(parts)
                .into_iter()
                .map(|segment| {
                    view! { <span class=segment.class data-part=segment.part>{segment.text}</span> }
                })
                .collect_view(),
        ),
    }
}

/// Optional secondary line displayed beneath a cell's primary value.
pub fn cell_sub(row: &Value, column: &GridColumn, locale: &str) -> Option<String> {
    cell_sub_with_parts(row, column, locale).0
}

/// A cell's secondary line and, for a [`GridColumn::with_sub_parts`] column, its parts, building the parts once
/// (O5): the line is the parts' joined text there, and [`cell_sub`]'s plain value otherwise (no parts).
pub fn cell_sub_with_parts(
    row: &Value,
    column: &GridColumn,
    locale: &str,
) -> (Option<String>, Option<GridSubParts>) {
    if column.sub_parts.is_some() {
        let parts = cell_sub_parts(row, column, locale);
        return (parts.as_ref().map(GridSubParts::text), parts);
    }
    (cell_sub_plain(row, column, locale), None)
}

/// The plain [`GridColumn::with_sub`] line (no parts).
fn cell_sub_plain(row: &Value, column: &GridColumn, locale: &str) -> Option<String> {
    let key = column.sub_key.as_deref()?;
    let raw = cell_text(row, key);
    if raw.is_empty() {
        None
    } else {
        Some(af_web_core::format::humanize_value(&raw, locale))
    }
}

/// Optional status dot tone for a cell (`ok`, `warn`, `bad`, or `accent`).
pub fn cell_tone(row: &Value, column: &GridColumn) -> Option<&'static str> {
    let key = column.tone_key.as_deref()?;
    normalize_v2_tone(&cell_text(row, key))
}

/// Optional accessible label describing a cell's status tone dot (for example
/// `"Warning"` or `"Critical"`). Returns `None` when empty or unset.
pub fn cell_tone_label(row: &Value, column: &GridColumn) -> Option<String> {
    let key = column.tone_label_key.as_deref()?;
    let raw = cell_text(row, key);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Class list for the DataGrid scroll viewport (`fill` omits the fixed 440px utility cap).
pub fn grid_viewport_class(fill: bool) -> &'static str {
    if fill {
        "af-grid af-grid-fill obs-scroller overflow-auto"
    } else {
        "af-grid obs-scroller max-h-[440px] overflow-auto"
    }
}

/// Class list for the DataGrid row-count / keyboard-hint footer.
pub fn grid_footer_class(hide_footer: bool) -> &'static str {
    if hide_footer {
        "sr-only"
    } else {
        "text-xs text-slate-400"
    }
}

/// Initial `(column_key, descending)` sort state for `DataGrid`.
/// Defaults to unsorted when `None` or when the key is empty.
pub fn initial_sort_state(initial_sort: Option<(String, bool)>) -> (String, bool) {
    match initial_sort {
        Some((key, descending)) if !key.is_empty() => (key, descending),
        _ => (String::new(), false),
    }
}

/// Opt-in "no matching rows" state for `DataGrid` (D28). When a search hides
/// every row, the grid shows `icon` + `title` + `hint` (catalog keys) centred in
/// place of the table, and hides its row-count / keyboard-hint footer. Without
/// it the grid keeps the generic `Grid.noMatchingRows` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridNoMatch {
    pub title: String,
    pub hint: String,
    pub icon: Option<crate::IconName>,
}

impl GridNoMatch {
    pub fn new(title: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            hint: hint.into(),
            icon: None,
        }
    }

    pub fn icon(mut self, icon: crate::IconName) -> Self {
        self.icon = Some(icon);
        self
    }
}

/// Virtual-scroll window `(start, end)` for `len` rows of `row_height`px.
pub fn grid_window_with_height(
    scroll_top: f64,
    viewport_height: f64,
    len: usize,
    row_height: usize,
) -> (usize, usize) {
    let row_h = row_height.max(1) as f64;
    let start = ((scroll_top / row_h).floor() as usize)
        .saturating_sub(5)
        .min(len);
    let end = (start + (viewport_height / row_h).ceil() as usize + 12).min(len);
    (start, end)
}

/// Virtual-scroll window `(start, end)` for `len` rows of 44px. A viewport that
/// is as tall as its content (a `fill` grid that isn't height-capped, e.g. on
/// phones where the page scrolls) yields `end == len`, so every row renders.
pub fn grid_window(scroll_top: f64, viewport_height: f64, len: usize) -> (usize, usize) {
    grid_window_with_height(scroll_top, viewport_height, len, 44)
}

/// Keyboard-cursor index after the row count changes to `len`. With
/// `keep_when_empty` (D27) a zero-row result leaves the cursor where it was, so
/// it comes back unchanged when the rows return; it is still clamped to the
/// last row whenever rows exist.
pub fn grid_cursor_for_len(current: usize, len: usize, keep_when_empty: bool) -> usize {
    if len == 0 {
        if keep_when_empty {
            current
        } else {
            0
        }
    } else {
        current.min(len - 1)
    }
}

/// New `scrollTop` that keeps cursor row `index` (44px rows, one row of
/// look-ahead) inside a grid scroller, or `None` when it is already visible.
pub fn grid_cursor_scroll_top(index: usize, scroll_top: i32, client_height: i32) -> Option<i32> {
    grid_cursor_scroll_top_with_height(index, scroll_top, client_height, 44)
}

/// New `scrollTop` for cursor row `index` with custom `row_height`px rows.
fn grid_cursor_scroll_top_with_height(
    index: usize,
    scroll_top: i32,
    client_height: i32,
    row_height: i32,
) -> Option<i32> {
    let row_h = row_height.max(1);
    let y = index as i32 * row_h;
    if y < scroll_top {
        Some(y)
    } else if y + row_h * 2 > scroll_top + client_height {
        Some(y + row_h * 2 - client_height)
    } else {
        None
    }
}

/// Opt-in (D41, [`DataGrid`]'s `cursor_below_head`): new `scrollTop` that keeps cursor row `index` fully
/// visible in a scroller whose sticky header is `head` px tall, or `None` when it already is. Rows are 44px and
/// start under the header. A row above the port (or under the header) lands with its top right under the
/// header; a row below the port lands with its bottom on the port's bottom edge, with no look-ahead. With a
/// port of `head` plus whole rows, both land on row boundaries. Moving up is the same as
/// [`grid_cursor_scroll_top`].
pub fn grid_cursor_scroll_top_below_head(
    index: usize,
    scroll_top: i32,
    client_height: i32,
    head: i32,
) -> Option<i32> {
    let y = index as i32 * 44;
    let bottom = head + y + 44;
    if y < scroll_top {
        Some(y)
    } else if bottom > scroll_top + client_height {
        Some(bottom - client_height)
    } else {
        None
    }
}

/// Full height of a fill grid's rows: the 36px header plus 44px per row, or 0
/// with no rows (the empty block sizes itself).
pub fn grid_fill_content_height(len: usize) -> usize {
    if len == 0 {
        0
    } else {
        36 + len * 44
    }
}

/// Whether a grid viewport is its own vertical scroller (content taller than
/// its box). A `fill` grid that isn't height-capped is not: the page scrolls.
pub fn grid_scrolls_itself(scroll_height: i32, client_height: i32) -> bool {
    scroll_height > client_height + 1
}

/// Whether the row-count / keyboard-hint footer renders. With the D28
/// no-match opt-in it is hidden when no row matches the search.
pub fn grid_footer_visible(has_rows: bool, matching: usize, no_match_opt_in: bool) -> bool {
    has_rows && !(no_match_opt_in && matching == 0)
}

/// Class list for the persistent `role="status"` region when `no_match` is enabled.
/// Keeps the live region mounted when zero rows match (visually hidden as `sr-only`),
/// and restores the footer class once rows match again.
pub fn grid_no_match_status_class(
    hide_footer: bool,
    has_rows: bool,
    matching: usize,
) -> &'static str {
    if grid_footer_visible(has_rows, matching, true) {
        grid_footer_class(hide_footer)
    } else {
        "sr-only"
    }
}

fn sort_number(row: &Value, key: &str, column_numeric: bool) -> Option<f64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) if column_numeric => {
            s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

/// Compares two rows for a sorted column.
///
/// When `column.sort_key` is set via [`GridColumn::sort_by`], missing or blank
/// values at `sort_key` always sort last (in both ascending and descending
/// order), and present values compare numerically when both are numeric or
/// case-insensitively by `cell_text(row, sort_key)` otherwise.
///
/// When `column.sort_key` is `None`, legacy comparison on `key` is unchanged.
pub fn compare_grid_rows(
    a: &Value,
    b: &Value,
    key: &str,
    column: Option<&GridColumn>,
    descending: bool,
) -> std::cmp::Ordering {
    let numeric = column.is_some_and(|col| col.numeric);
    if let Some(sort_key) = column.and_then(|col| col.sort_key.as_deref()) {
        let a_text = cell_text(a, sort_key);
        let b_text = cell_text(b, sort_key);
        let a_missing = a_text.trim().is_empty();
        let b_missing = b_text.trim().is_empty();
        match (a_missing, b_missing) {
            (true, true) => return std::cmp::Ordering::Equal,
            (true, false) => return std::cmp::Ordering::Greater,
            (false, true) => return std::cmp::Ordering::Less,
            (false, false) => {}
        }
        let order = match (
            sort_number(a, sort_key, numeric),
            sort_number(b, sort_key, numeric),
        ) {
            (Some(av), Some(bv)) => av.total_cmp(&bv),
            _ => a_text.to_lowercase().cmp(&b_text.to_lowercase()),
        };
        return if descending { order.reverse() } else { order };
    }

    let order = if numeric {
        a[key]
            .as_f64()
            .unwrap_or_default()
            .total_cmp(&b[key].as_f64().unwrap_or_default())
    } else {
        cell_text(a, key)
            .to_lowercase()
            .cmp(&cell_text(b, key).to_lowercase())
    };
    if descending {
        order.reverse()
    } else {
        order
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Col0DetailSpec {
    button_class: &'static str,
    aria_label: String,
    aria_describedby: Option<String>,
    sub_id: Option<String>,
    tone_label_id: Option<String>,
    value: String,
    sub: Option<String>,
    tone: Option<&'static str>,
    tone_label: Option<String>,
    tone_title: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn col0_detail_spec(
    grid_id: usize,
    row_index: usize,
    name: String,
    value: String,
    sub: Option<String>,
    tone: Option<&'static str>,
    tone_label: Option<String>,
    describe_sub: bool,
) -> Col0DetailSpec {
    let tone_title = tone_label.as_ref().map(|lbl| format!("{lbl}: {value}"));
    let sub_id = sub
        .is_some()
        .then(|| format!("af-grid-{grid_id}-r{row_index}-sub"));
    let tone_label_id = tone_label
        .is_some()
        .then(|| format!("af-grid-{grid_id}-r{row_index}-tone"));
    // D43: a `sub_out_of_description` column keeps the line out of the description (the id stays on the line).
    let described_sub = sub_id.as_ref().filter(|_| describe_sub);
    let aria_describedby = match (&tone_label_id, described_sub) {
        (Some(t), Some(s)) => Some(format!("{t} {s}")),
        (Some(t), None) => Some(t.clone()),
        (None, Some(s)) => Some(s.clone()),
        (None, None) => None,
    };
    let button_class = if sub.is_some() {
        "af-grid-detail af-grid-stack"
    } else {
        "af-grid-detail"
    };
    Col0DetailSpec {
        button_class,
        aria_label: name,
        aria_describedby,
        sub_id,
        tone_label_id,
        value,
        sub,
        tone,
        tone_label,
        tone_title,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TonedCellSpec {
    tone: &'static str,
    sr_text: Option<String>,
    title: Option<String>,
    value: String,
}

fn toned_cell_spec(value: String, tone: &'static str, tone_label: Option<String>) -> TonedCellSpec {
    let sr_text = tone_label.as_ref().map(|lbl| format!("{lbl}: "));
    let title = tone_label.as_ref().map(|lbl| format!("{lbl}: {value}"));
    TonedCellSpec {
        tone,
        sr_text,
        title,
        value,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_col0_detail(
    grid_id: usize,
    row_index: usize,
    name: String,
    value: String,
    sub: Option<String>,
    tone: Option<&'static str>,
    tone_label: Option<String>,
    describe_sub: bool,
    stamp: Option<af_web_core::format::TimestampParts>,
) -> impl IntoView {
    let spec = col0_detail_spec(
        grid_id,
        row_index,
        name,
        value,
        sub,
        tone,
        tone_label,
        describe_sub,
    );
    // A column-0 timestamp shows as date, separator and time spans, as in a plain cell.
    let label = match stamp {
        Some(parts) => timestamp_spans(parts).into_any(),
        None => spec.value.into_any(),
    };
    if let Some(sub_text) = spec.sub {
        let sub_title = sub_text.clone();
        let sr_sub = sub_text.clone();
        let sub_id = spec.sub_id;
        let tone_label_id = spec.tone_label_id;
        let describedby = spec.aria_describedby;
        leptos::either::EitherOf3::A(view! {
            <button
                type="button"
                class=spec.button_class
                aria-label=spec.aria_label
                aria-describedby=describedby
            >
                <span class="af-grid-value" title=spec.tone_title>
                    {spec.tone.map(|t| view! { <span class="af-v2-dot" data-tone=t aria-hidden="true"></span> })}
                    {spec.tone_label.map(|lbl| view! { <span id=tone_label_id class="sr-only">{format!("{lbl}: ")}</span> })}
                    <span class="truncate">{label}</span>
                    <span aria-hidden="true">"›"</span>
                </span>
                <span id=sub_id class="af-grid-sub truncate" title=sub_title>{sub_text}</span>
            </button>
            <span class="sr-only">{sr_sub}</span>
        })
    } else if let Some(t) = spec.tone {
        let tone_label_id = spec.tone_label_id;
        let describedby = spec.aria_describedby;
        leptos::either::EitherOf3::B(view! {
            <button
                type="button"
                class=spec.button_class
                aria-label=spec.aria_label
                aria-describedby=describedby
                title=spec.tone_title
            >
                <span class="af-v2-dot" data-tone=t aria-hidden="true"></span>
                {spec.tone_label.map(|lbl| view! { <span id=tone_label_id class="sr-only">{format!("{lbl}: ")}</span> })}
                <span class="truncate">{label}</span>
                <span aria-hidden="true">"›"</span>
            </button>
        })
    } else {
        leptos::either::EitherOf3::C(view! {
            <button type="button" class=spec.button_class aria-label=spec.aria_label>
                <span class="truncate">{label}</span>
                <span aria-hidden="true">"›"</span>
            </button>
        })
    }
}

fn render_toned_cell(
    value: String,
    tone: &'static str,
    tone_label: Option<String>,
) -> impl IntoView {
    let spec = toned_cell_spec(value, tone, tone_label);
    view! {
        <span class="af-grid-tone" title=spec.title>
            <span class="af-v2-dot" data-tone=spec.tone aria-hidden="true"></span>
            {spec.sr_text.map(|text| view! { <span class="sr-only">{text}</span> })}
            <span class="truncate">{spec.value}</span>
        </span>
    }
}

/// Optional chip tone for a chip-formatted cell (`ok`, `warn`, `bad`, or `accent`).
pub fn cell_chip_tone(row: &Value, column: &GridColumn) -> Option<&'static str> {
    let key = column.chip_tone_key.as_deref()?;
    normalize_v2_tone(&cell_text(row, key))
}

/// Whether the cell renders its value as an `.af-v2-chip`.
pub fn cell_is_chip(row: &Value, column: &GridColumn, displayed: &str) -> bool {
    column.as_chip
        && !displayed.is_empty()
        && !cell_matches_any(row, column, displayed, &column.chip_plain_when)
}

/// Whether the cell should carry the `af-grid-faint` class.
pub fn cell_is_faint(row: &Value, column: &GridColumn, displayed: &str) -> bool {
    let tone_is_faint = column.tone_key.as_deref().is_some_and(|key| {
        matches!(
            cell_text(row, key).trim().to_ascii_lowercase().as_str(),
            "faint" | "muted"
        )
    });
    column.faint || tone_is_faint || cell_matches_any(row, column, displayed, &column.faint_when)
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
        "globe" => Some(crate::IconName::Globe),
        "key" => Some(crate::IconName::Key),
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
    if let Some(display_key) = column.display_key.as_deref() {
        if let Some(Value::String(text)) = row.get(display_key) {
            if !text.is_empty() {
                return text.clone();
            }
        }
    }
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
        if let Some(sub_key) = column.sub_key.as_deref() {
            let sub_raw = cell_text(row, sub_key);
            if !sub_raw.is_empty() {
                let sub_display = af_web_core::format::humanize_value(&sub_raw, locale);
                if sub_display != sub_raw {
                    terms.push(sub_display);
                }
                terms.push(sub_raw);
            }
        }
        if let Some(parts) = cell_sub_parts(row, column, locale) {
            terms.push(parts.text());
        }
    }
    terms.join(" ")
}

/// Precomputes the non-empty row key value for selection matching (`None` when
/// `row_key` is empty or the row has no value at `row_key`).
pub fn precompute_row_key(row: &Value, row_key: &str) -> Option<String> {
    if row_key.is_empty() {
        return None;
    }
    let actual = cell_text(row, row_key);
    (!actual.is_empty()).then_some(actual)
}

/// Matches a precomputed row key against the externally selected key.
pub fn precomputed_row_is_selected(actual: Option<&str>, selected: Option<&str>) -> bool {
    match (actual, selected.filter(|value| !value.is_empty())) {
        (Some(actual), Some(expected)) => actual == expected,
        _ => false,
    }
}

/// Whether `row` matches the externally selected `row_key` value.
pub fn row_is_selected(row: &Value, row_key: &str, selected: Option<&str>) -> bool {
    precomputed_row_is_selected(precompute_row_key(row, row_key).as_deref(), selected)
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
            let raw = cell_text(row, &column.key);
            let raw_attr = cell_raw_attr(&raw, &column);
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
            } else if cell_uses_label_span(&column, empty) {
                view! { <span class="af-grid-label">{value}</span> }.into_any()
            } else if let Some(parts) = cell_timestamp_parts(row, &column, &value, locale) {
                timestamp_spans(parts).into_any()
            } else {
                value.into_any()
            };
            view! {
                <td
                    role="gridcell"
                    data-grid-col=column.key.clone()
                    data-grid-raw=raw_attr
                    class=td_class
                    title=raw
                >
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

/// Deadband (px) above [`grid_min_width`] that prevents stack/unstack
/// oscillation when a classic vertical scrollbar changes container width.
const STACK_HYSTERESIS_PX: f64 = 24.0;

/// Whether a container this wide is too narrow for the table's columns.
fn grid_stacks(width: f64, columns_len: usize) -> bool {
    width < grid_min_width(columns_len) as f64
}

/// Applies [`STACK_HYSTERESIS_PX`] deadband once stacked so scrollbar width
/// changes cannot flip-flop between stacked and table layouts.
fn grid_stacks_with_hysteresis(width: f64, columns_len: usize, currently_stacked: bool) -> bool {
    if currently_stacked {
        width < grid_min_width(columns_len) as f64 + STACK_HYSTERESIS_PX
    } else {
        grid_stacks(width, columns_len)
    }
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
        let clipped = value.scroll_width() > value.client_width()
            || value.scroll_height() > value.client_height();
        let _ = if clipped {
            value.set_attribute("data-clipped", "")
        } else {
            value.remove_attribute("data-clipped")
        };
    }
}

/// Clears `data-clipped` attributes when entering stacked card mode.
fn clear_clipped_values(viewport: &web_sys::Element) {
    let Ok(values) = viewport.query_selector_all(".af-grid-value[data-clipped]") else {
        return;
    };
    for index in 0..values.length() {
        if let Some(value) = values
            .item(index)
            .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
        {
            let _ = value.remove_attribute("data-clipped");
        }
    }
}

/// Page-supplied content for one body cell: `(column key, row)` returns the view
/// that replaces the default text (a switch, a status chip), or `None` to keep
/// the default cell. A control placed here stops its own click from reaching the
/// row, so it does not also activate it.
pub type GridCellView = Callback<(String, Value), Option<AnyView>>;

#[cfg(test)]
mod tests {
    /// grid.rs without its test module (S4): a source check can't be satisfied by its own literal.
    fn production_source() -> String {
        let src = include_str!("grid.rs");
        let start = src.find("#[cfg(test)]\nmod tests").expect("test module");
        let end = src
            .find("#[component]\npub fn DataGrid(")
            .expect("DataGrid");
        assert!(end > start);
        format!("{}{}", &src[..start], &src[end..])
    }
    use super::*;
    #[test]
    fn footer_summary_splits_only_when_asked_and_keeps_the_text() {
        assert_eq!(
            split_footer_summary(false, "5 rows · Use ↑ ↓ to navigate"),
            None
        );
        let (count, hint) = split_footer_summary(true, "5 rows · Use ↑ ↓ to navigate").unwrap();
        assert_eq!(count, "5 rows");
        assert_eq!(hint, " · Use ↑ ↓ to navigate");
        assert_eq!(format!("{count}{hint}"), "5 rows · Use ↑ ↓ to navigate");
        assert_eq!(split_footer_summary(true, "5 rows"), None);
    }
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
    fn stacked_mode_hysteresis_stops_scrollbar_oscillation() {
        // 5 columns: threshold is 680px, hysteresis releases at 704px.
        assert!(grid_stacks_with_hysteresis(674.0, 5, false));
        assert!(grid_stacks_with_hysteresis(689.0, 5, true));
        assert!(grid_stacks_with_hysteresis(703.0, 5, true));
        assert!(!grid_stacks_with_hysteresis(704.0, 5, true));
        assert!(!grid_stacks_with_hysteresis(680.0, 5, false));
        assert!(grid_stacks_with_hysteresis(679.0, 5, false));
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
                .search_placeholder("Filter this page")
                .build();
            assert!(!v1_props.v2);
            assert!(v1_props.searchable);
            assert!(v1_props.count_label.is_none());
            assert_eq!(
                v1_props.search_placeholder.map(|s| s.get_untracked()),
                Some("Filter this page".to_string())
            );
            assert!(v1_props.show_kbd_footer);
            assert!(v1_props.kbd_hint.is_none());
            assert!(v1_props.row_key.is_none());

            let method_col =
                GridColumn::label("playMethod", "Play method").display_by("_playMethodDisplay");
            let method_row = serde_json::json!({
                "playMethod": "DirectPlay",
                "_playMethodDisplay": "Direkte Wiedergabe"
            });
            assert_eq!(
                cell_display(&method_row, &method_col, "de"),
                "Direkte Wiedergabe"
            );
            assert_eq!(cell_text(&method_row, "playMethod"), "DirectPlay");
            assert_eq!(
                cell_raw_attr(&cell_text(&method_row, "playMethod"), &method_col).as_deref(),
                Some("DirectPlay")
            );
            let method_search = grid_search_text(&method_row, &[method_col], "de");
            assert!(
                method_search.contains("Direkte Wiedergabe"),
                "{method_search}"
            );
            assert!(method_search.contains("DirectPlay"), "{method_search}");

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

    #[test]
    fn v2_grid_preserves_column_raw_label_and_timestamp_hooks() {
        let label_col = GridColumn::label("method", "Method");
        let label_row = serde_json::json!({ "method": "direct_play" });
        let raw = cell_text(&label_row, &label_col.key);
        assert_eq!(
            cell_raw_attr(&raw, &label_col).as_deref(),
            Some("direct_play")
        );
        assert!(cell_uses_label_span(&label_col, false));
        assert!(!cell_uses_label_span(&label_col, true));

        let stamp_col = GridColumn::new("seen", "Seen");
        let stamp_row = serde_json::json!({ "seen": "2026-04-01T14:30:00Z" });
        let shown = cell_display(&stamp_row, &stamp_col, "en");
        let parts = cell_timestamp_parts(&stamp_row, &stamp_col, &shown, "en")
            .expect("ISO timestamp splits cleanly into parts");
        assert!(!parts.date.is_empty() && !parts.time.is_empty());

        let production = production_source();
        // Verify both v2 <th> and v2_grid_cells <td> carry the hooks without relying on v1.
        let v2_fn = production
            .split("fn v2_grid_cells")
            .nth(1)
            .and_then(|s| s.split("\nfn ").next())
            .expect("v2_grid_cells present");
        assert!(v2_fn.contains("cell_raw_attr"));
        assert!(v2_fn.contains("cell_uses_label_span"));
        assert!(v2_fn.contains("af-grid-label"));
        assert!(v2_fn.contains("cell_timestamp_parts"));
        assert!(v2_fn.contains("timestamp_spans"));
        assert!(v2_fn.contains("data-grid-col=column.key.clone()"));
        assert!(v2_fn.contains("data-grid-raw=raw_attr"));

        let v2_th = production
            .split("class=\"af-v2-grid-table")
            .nth(1)
            .and_then(|s| s.split("</thead>").next())
            .expect("v2 table thead present");
        assert!(v2_th.contains("data-grid-col=col_attr"));
    }

    #[test]
    fn sub_parts_opt_in_leaves_the_default_sub_line_byte_identical() {
        // D37: without `with_sub_parts`, the line's content renders exactly as the plain text did.
        let plain = GridColumn::new("username", "Username").with_sub("email");
        assert_eq!(plain.sub_parts, None);
        let row = serde_json::json!({"username": "maya", "email": "maya@example.com"});
        assert_eq!(cell_sub_parts(&row, &plain, "en"), None);
        assert_eq!(
            cell_sub(&row, &plain, "en").as_deref(),
            Some("maya@example.com")
        );
        for text in ["maya@example.com", "409 · Aligned <ffmpeg> & \"co\""] {
            assert_eq!(
                grid_sub_body(text.to_string(), None).to_html(),
                text.to_string().to_html()
            );
        }
        // The stacked branch's only change is the span's child: `{sub_text}` became the body helper. S4: search
        // the production source only (the test module cut out), so this literal can't satisfy itself.
        let production = production_source();
        assert_eq!(
            production
                .matches(r#"<span class="af-grid-sub truncate" title=sub_title>{grid_sub_body(sub_text, sub_parts)}</span>"#)
                .count(),
            1
        );
        assert!(!production
            .contains(r#"<span class="af-grid-sub truncate" title=sub_title>{sub_text}</span>"#));
        // O5: the parts are built once per cell; the line is their joined text, and a plain column has no parts.
        assert_eq!(
            cell_sub_with_parts(&row, &plain, "en"),
            (Some("maya@example.com".to_string()), None)
        );
        let parts_col =
            GridColumn::label("action_label", "Action").with_sub_parts("target_id", "detail");
        let event =
            serde_json::json!({"action_label": "x", "target_id": "409", "detail": "Aligned"});
        let (line, parts) = cell_sub_with_parts(&event, &parts_col, "en");
        assert_eq!(line.as_deref(), Some("409 · Aligned"));
        assert_eq!(parts, cell_sub_parts(&event, &parts_col, "en"));
        assert_eq!(line, cell_sub(&event, &parts_col, "en"));
        // The search text of a plain sub column is unchanged too.
        assert_eq!(
            grid_search_text(&row, std::slice::from_ref(&plain), "en"),
            "maya maya@example.com"
        );
    }
    #[test]
    fn sub_parts_render_each_part_and_never_a_dangling_separator() {
        let col = GridColumn::label("action_label", "Action").with_sub_parts("target_id", "detail");
        let both = serde_json::json!({"target_id": "409", "detail": " Aligned ffmpeg "});
        let parts = cell_sub_parts(&both, &col, "en").expect("both parts");
        assert_eq!(parts.first, "409");
        assert_eq!(parts.second, "Aligned ffmpeg");
        assert_eq!(
            cell_sub(&both, &col, "en").as_deref(),
            Some("409 · Aligned ffmpeg")
        );
        let seg = |class: &'static str, part: Option<&'static str>, text: &str| GridSubSegment {
            class,
            part,
            text: text.into(),
        };
        assert_eq!(
            grid_sub_segments(parts),
            vec![
                seg("af-grid-sub-part", Some("first"), "409"),
                seg("af-grid-sub-sep", None, " · "),
                seg("af-grid-sub-part", Some("second"), "Aligned ffmpeg"),
            ]
        );
        let target_only = serde_json::json!({"target_id": "svc", "detail": "  "});
        assert_eq!(cell_sub(&target_only, &col, "en").as_deref(), Some("svc"));
        assert_eq!(
            grid_sub_segments(cell_sub_parts(&target_only, &col, "en").expect("target")),
            vec![seg("af-grid-sub-part", Some("first"), "svc")]
        );
        let detail_only = serde_json::json!({"target_id": "", "detail": "Restarted"});
        assert_eq!(
            cell_sub(&detail_only, &col, "en").as_deref(),
            Some("Restarted")
        );
        assert_eq!(
            grid_sub_segments(cell_sub_parts(&detail_only, &col, "en").expect("detail")),
            vec![seg("af-grid-sub-part", Some("second"), "Restarted")]
        );
        let neither = serde_json::json!({"target_id": null});
        assert_eq!(cell_sub_parts(&neither, &col, "en"), None);
        assert_eq!(cell_sub(&neither, &col, "en"), None);
        assert!(grid_search_text(&both, std::slice::from_ref(&col), "en")
            .contains("409 · Aligned ffmpeg"));
    }
    #[test]
    fn default_columns_keep_legacy_defaults_and_search_text_unchanged() {
        let col = GridColumn::new("username", "Username").medium();
        assert_eq!(col.sub_key, None);
        assert_eq!(col.sub_parts, None);
        assert_eq!(col.tone_key, None);
        assert!(!col.as_chip);
        assert_eq!(col.chip_tone_key, None);
        assert!(col.chip_plain_when.is_empty());
        assert!(!col.mono);
        assert!(!col.faint);
        assert!(col.faint_when.is_empty());
        assert!(!col.lead);
        assert!(!col.align_end);
        assert_eq!(col.sort_key, None);

        let row = serde_json::json!({
            "id": 1,
            "username": "alex",
            "email": "alex@example.com",
            "role": "admin",
            "role_label": "Administrator"
        });
        let legacy_cols = [
            GridColumn::numeric("id", "ID").narrow(),
            GridColumn::new("username", "Username").medium(),
            GridColumn::label("role_label", "Role"),
        ];
        assert_eq!(
            grid_search_text(&row, &legacy_cols, "en"),
            "1 alex Administrator admin"
        );
        assert_eq!(cell_sub(&row, &col, "en"), None);
        assert_eq!(cell_tone(&row, &col), None);
        assert_eq!(cell_chip_tone(&row, &col), None);
        assert!(!cell_is_chip(&row, &col, "alex"));
        assert!(!cell_is_faint(&row, &col, "alex"));
        assert!(!row_is_selected(&row, "", Some("1")));
    }
    #[test]
    fn v2_column_builders_expose_sub_tone_chip_faint_and_selection_helpers() {
        let admin_row = serde_json::json!({
            "id": 1,
            "username": "alex",
            "email": "alex@example.com",
            "role": "admin",
            "role_label": "Administrator",
            "two_factor": "Enabled",
            "two_factor_label": "Aktiviert",
            "two_factor_tone": "ok",
            "severity_tone": "warn",
            "ip_address": "198.51.100.14"
        });
        let user_row = serde_json::json!({
            "id": 2,
            "username": "sam",
            "email": "sam@example.com",
            "role": "user",
            "role_label": "Benutzer",
            "two_factor": "Off",
            "two_factor_label": "Aus",
            "two_factor_tone": "none",
            "severity_tone": "info",
            "ip_address": "127.0.0.1"
        });

        let user_col = GridColumn::new("username", "Username")
            .medium()
            .with_sub("email");
        assert_eq!(
            cell_sub(&admin_row, &user_col, "en"),
            Some("alex@example.com".to_string())
        );
        assert_eq!(
            grid_search_text(&admin_row, &[user_col], "en"),
            "alex alex@example.com"
        );

        let role_col = GridColumn::label("role_label", "Role")
            .chip()
            .plain_when(["user", "User"]);
        assert!(cell_is_chip(&admin_row, &role_col, "Administrator"));
        assert!(!cell_is_chip(&user_row, &role_col, "Benutzer"));
        assert_eq!(cell_chip_tone(&admin_row, &role_col), None);

        let toned_chip_col = GridColumn::new("role_label", "Role").with_chip_tone("severity_tone");
        assert_eq!(cell_chip_tone(&admin_row, &toned_chip_col), Some("warn"));
        assert_eq!(cell_chip_tone(&user_row, &toned_chip_col), None);

        let tfa_col = GridColumn::new("two_factor_label", "Two-factor")
            .with_tone("two_factor_tone")
            .faint_when(["Off"]);
        assert_eq!(cell_tone(&admin_row, &tfa_col), Some("ok"));
        assert_eq!(cell_tone(&user_row, &tfa_col), None);
        assert!(!cell_is_faint(&admin_row, &tfa_col, "Aktiviert"));
        assert!(cell_is_faint(&user_row, &tfa_col, "Aus"));

        let faint_tone_row = serde_json::json!({
            "two_factor_label": "Off",
            "two_factor_tone": "faint",
        });
        let muted_tone_row = serde_json::json!({
            "two_factor_label": "Off",
            "two_factor_tone": "muted",
        });
        let tfa_tone_only =
            GridColumn::new("two_factor_label", "Two-factor").with_tone("two_factor_tone");
        assert_eq!(cell_tone(&faint_tone_row, &tfa_tone_only), None);
        assert!(cell_is_faint(&faint_tone_row, &tfa_tone_only, "Off"));
        assert_eq!(cell_tone(&muted_tone_row, &tfa_tone_only), None);
        assert!(cell_is_faint(&muted_tone_row, &tfa_tone_only, "Off"));

        let ip_col = GridColumn::new("ip_address", "IP address")
            .mono()
            .faint()
            .align_end();
        assert!(ip_col.mono);
        assert!(ip_col.faint);
        assert!(ip_col.align_end);
        assert!(cell_is_faint(&admin_row, &ip_col, "198.51.100.14"));

        let actor_col = GridColumn::new("username", "Actor").lead();
        assert!(actor_col.lead);

        assert!(row_is_selected(&admin_row, "id", Some("1")));
        assert!(!row_is_selected(&admin_row, "id", Some("2")));
        assert!(!row_is_selected(&admin_row, "id", None));
    }

    #[test]
    fn col0_stacked_detail_exposes_sub_and_tone_to_at_while_keeping_default_byte_identical() {
        let default_spec = col0_detail_spec(
            3,
            2,
            "Details · alex".into(),
            "alex".into(),
            None,
            None,
            None,
            true,
        );
        assert_eq!(default_spec.button_class, "af-grid-detail");
        assert_eq!(default_spec.aria_label, "Details · alex");
        assert_eq!(default_spec.aria_describedby, None);
        assert_eq!(default_spec.sub_id, None);
        assert_eq!(default_spec.tone_label_id, None);
        assert_eq!(default_spec.sub, None);
        assert_eq!(default_spec.tone, None);
        assert_eq!(default_spec.tone_title, None);

        let stacked_spec = col0_detail_spec(
            3,
            2,
            "Details · alex".into(),
            "alex".into(),
            Some("alex@example.com".into()),
            None,
            None,
            true,
        );
        assert_eq!(stacked_spec.button_class, "af-grid-detail af-grid-stack");
        assert_eq!(stacked_spec.aria_label, "Details · alex");
        assert_eq!(stacked_spec.sub_id.as_deref(), Some("af-grid-3-r2-sub"));
        assert_eq!(stacked_spec.tone_label_id, None);
        assert_eq!(
            stacked_spec.aria_describedby.as_deref(),
            Some("af-grid-3-r2-sub")
        );
        assert_eq!(stacked_spec.value, "alex");
        assert_eq!(stacked_spec.sub.as_deref(), Some("alex@example.com"));

        let stacked_toned_spec = col0_detail_spec(
            4,
            7,
            "Details · sam".into(),
            "sam".into(),
            Some("sam@example.com".into()),
            Some("warn"),
            Some("Warning".into()),
            true,
        );
        assert_eq!(
            stacked_toned_spec.tone_label_id.as_deref(),
            Some("af-grid-4-r7-tone")
        );
        assert_eq!(
            stacked_toned_spec.sub_id.as_deref(),
            Some("af-grid-4-r7-sub")
        );
        assert_eq!(
            stacked_toned_spec.aria_describedby.as_deref(),
            Some("af-grid-4-r7-tone af-grid-4-r7-sub")
        );

        let toned_only_spec = col0_detail_spec(
            5,
            1,
            "Details · alert".into(),
            "alert".into(),
            None,
            Some("bad"),
            Some("Critical".into()),
            true,
        );
        assert_eq!(toned_only_spec.sub_id, None);
        assert_eq!(
            toned_only_spec.tone_label_id.as_deref(),
            Some("af-grid-5-r1-tone")
        );
        assert_eq!(
            toned_only_spec.aria_describedby.as_deref(),
            Some("af-grid-5-r1-tone")
        );

        // Verify the stacked branch renders aria-describedby, id on sub/tone spans,
        // and the zero-layout sr-only sibling after </button>, while branch C stays unchanged.
        let src = include_str!("grid.rs");
        let fn_start = src
            .find("fn render_col0_detail(")
            .expect("render_col0_detail exists");
        let fn_end = src[fn_start..]
            .find("fn render_toned_cell(")
            .expect("render_toned_cell follows");
        let fn_body = &src[fn_start..fn_start + fn_end];
        let branch_a_end = fn_body
            .find("EitherOf3::B")
            .expect("branch B follows branch A");
        let branch_a = &fn_body[..branch_a_end];
        let btn_close = branch_a.find("</button>").expect("stacked closing button");
        let inside_button = &branch_a[..btn_close];
        let after_button = &branch_a[btn_close..];
        assert!(
            inside_button.contains("aria-describedby=describedby")
                && inside_button.contains(r#"<span class="af-grid-value""#)
                && inside_button.contains(r#"<span id=sub_id class="af-grid-sub truncate""#)
                && inside_button.contains(r#"<span id=tone_label_id class="sr-only">"#),
            "stacked detail button must expose sub and tone label via aria-describedby"
        );
        assert!(
            after_button.contains(r#"<span class="sr-only">{sr_sub}</span>"#),
            "stacked branch must emit a zero-layout sr-only sibling after </button>"
        );
        let branch_c_start = fn_body.find("EitherOf3::C").expect("branch C exists");
        let branch_c = &fn_body[branch_c_start..];
        assert!(
            !branch_c.contains("aria-describedby") && !branch_c.contains("sr-only"),
            "default non-stacked branch C must remain byte-identical"
        );
    }

    #[test]
    fn initial_sort_and_row_key_precomputation_keep_defaults_fast_and_unchanged() {
        assert_eq!(initial_sort_state(None), (String::new(), false));
        assert_eq!(
            initial_sort_state(Some((String::new(), true))),
            (String::new(), false)
        );
        assert_eq!(
            initial_sort_state(Some(("timestamp".into(), true))),
            ("timestamp".into(), true)
        );
        assert_eq!(
            initial_sort_state(Some(("username".into(), false))),
            ("username".into(), false)
        );

        let row = serde_json::json!({ "id": 42, "username": "alex" });
        assert_eq!(precompute_row_key(&row, ""), None);
        assert_eq!(precompute_row_key(&row, "missing"), None);
        assert_eq!(precompute_row_key(&row, "id").as_deref(), Some("42"));
        assert!(precomputed_row_is_selected(Some("42"), Some("42")));
        assert!(!precomputed_row_is_selected(Some("42"), Some("7")));
        assert!(!precomputed_row_is_selected(Some("42"), Some("")));
        assert!(!precomputed_row_is_selected(Some("42"), None));
        assert!(!precomputed_row_is_selected(None, Some("42")));
    }

    #[test]
    fn opt_in_fill_hide_footer_and_tone_label_keep_defaults_unchanged() {
        assert_eq!(
            grid_viewport_class(false),
            "af-grid obs-scroller max-h-[440px] overflow-auto"
        );
        assert_eq!(
            grid_viewport_class(true),
            "af-grid af-grid-fill obs-scroller overflow-auto"
        );
        assert!(!grid_viewport_class(true).contains("max-h-[440px]"));

        assert_eq!(grid_footer_class(false), "text-xs text-slate-400");
        assert_eq!(grid_footer_class(true), "sr-only");

        let plain_col = GridColumn::new("action", "Action").with_tone("severity_tone");
        assert_eq!(plain_col.tone_label_key, None);
        let warn_row = serde_json::json!({
            "action": "Peer grant updated",
            "severity_tone": "warn",
            "severity_label": "Warning"
        });
        let empty_label_row = serde_json::json!({
            "action": "Settings updated",
            "severity_tone": "warn",
            "severity_label": "   "
        });
        assert_eq!(cell_tone_label(&warn_row, &plain_col), None);

        let labelled_col = plain_col.with_tone_label("severity_label");
        assert_eq!(
            cell_tone_label(&warn_row, &labelled_col).as_deref(),
            Some("Warning")
        );
        assert_eq!(cell_tone_label(&empty_label_row, &labelled_col), None);

        let unlabelled = toned_cell_spec("Peer grant updated".into(), "warn", None);
        assert_eq!(unlabelled.tone, "warn");
        assert_eq!(unlabelled.sr_text, None);
        assert_eq!(unlabelled.title, None);

        let labelled = toned_cell_spec("Peer grant updated".into(), "warn", Some("Warning".into()));
        assert_eq!(labelled.tone, "warn");
        assert_eq!(labelled.sr_text.as_deref(), Some("Warning: "));
        assert_eq!(
            labelled.title.as_deref(),
            Some("Warning: Peer grant updated")
        );
    }

    #[test]
    fn title_by_reads_the_tooltip_from_another_key_and_defaults_to_the_raw_value() {
        let row = serde_json::json!({
            "when": "Dec 28, 2025",
            "when_full": "Dec 28, 2025, 10:47 PM",
            "blank": "  ",
            "count": 7,
        });
        // Default columns keep today's title: the raw value at `key`.
        let plain = GridColumn::new("when", "When");
        assert_eq!(plain.title_key, None);
        assert_eq!(cell_title(&row, &plain), cell_text(&row, "when"));
        assert_eq!(
            cell_title(&row, &GridColumn::numeric("count", "Count")),
            "7"
        );
        assert_eq!(cell_title(&row, &GridColumn::new("missing", "Missing")), "");
        // An empty key is the same as no opt-in.
        assert_eq!(GridColumn::new("when", "When").title_by("").title_key, None);

        let titled = GridColumn::new("when", "When").title_by("when_full");
        assert_eq!(titled.title_key.as_deref(), Some("when_full"));
        assert_eq!(cell_title(&row, &titled), "Dec 28, 2025, 10:47 PM");
        // A blank or missing title value falls back to the raw value at `key`.
        let blank = GridColumn::new("when", "When").title_by("blank");
        assert_eq!(cell_title(&row, &blank), "Dec 28, 2025");
        let missing = GridColumn::new("when", "When").title_by("nope");
        assert_eq!(cell_title(&row, &missing), "Dec 28, 2025");
        // The opt-in changes only the tooltip, never display or sorting.
        let locale = "en";
        assert_eq!(
            cell_display(&row, &titled, locale),
            cell_display(&row, &plain, locale)
        );
        assert_eq!(titled.sort_key, None);
    }

    #[test]
    fn sort_by_compares_raw_iso_dates_numbers_and_places_missing_last() {
        // Default column (sort_key == None) preserves legacy comparison on column.key.
        let default_col = GridColumn::new("created_label", "Created");
        assert_eq!(default_col.sort_key, None);
        assert_eq!(
            GridColumn::new("created_label", "Created")
                .sort_by("")
                .sort_key,
            None
        );

        let col = GridColumn::new("created_label", "Created").sort_by("created_sort");
        assert_eq!(col.sort_key.as_deref(), Some("created_sort"));

        let base_rows = vec![
            serde_json::json!({
                "id": "nov19",
                "created_label": "Nov 19, 2026",
                "created_sort": "2026-11-19T08:30:00Z"
            }),
            serde_json::json!({
                "id": "missing_null",
                "created_label": "Not reported",
                "created_sort": null
            }),
            serde_json::json!({
                "id": "dec1",
                "created_label": "Dec 1, 2025",
                "created_sort": "2025-12-01T00:00:00Z"
            }),
            serde_json::json!({
                "id": "aug5",
                "created_label": "Aug 5, 2026",
                "created_sort": "2026-08-05T10:00:00Z"
            }),
            serde_json::json!({
                "id": "missing_empty",
                "created_label": "Not reported",
                "created_sort": "   "
            }),
            serde_json::json!({
                "id": "nov2",
                "created_label": "Nov 2, 2026",
                "created_sort": "2026-11-02"
            }),
            serde_json::json!({
                "id": "missing_absent",
                "created_label": "Not reported"
            }),
            serde_json::json!({
                "id": "apr3",
                "created_label": "Apr 3, 2026",
                "created_sort": "2026-04-03T12:00:00Z"
            }),
        ];

        // Ascending: chronological across years/months/days, missing values last.
        let mut asc = base_rows.clone();
        asc.sort_by(|a, b| compare_grid_rows(a, b, &col.key, Some(&col), false));
        let asc_ids: Vec<&str> = asc.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(&asc_ids[..5], &["dec1", "apr3", "aug5", "nov2", "nov19"]);
        assert!(
            asc_ids[5..].iter().all(|id| id.starts_with("missing_")),
            "missing values must sort last in ascending order: {asc_ids:?}"
        );

        // Descending: reverse chronological, missing values STILL last.
        let mut desc = base_rows;
        desc.sort_by(|a, b| compare_grid_rows(a, b, &col.key, Some(&col), true));
        let desc_ids: Vec<&str> = desc.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(&desc_ids[..5], &["nov19", "nov2", "aug5", "apr3", "dec1"]);
        assert!(
            desc_ids[5..].iter().all(|id| id.starts_with("missing_")),
            "missing values must sort last in descending order: {desc_ids:?}"
        );

        // Numeric sort_by values compare as numbers (not lexicographically), missing last.
        let size_col = GridColumn::new("size_label", "Size").sort_by("size_bytes");
        let mut sizes = [
            serde_json::json!({ "id": "100", "size_label": "100 B", "size_bytes": 100 }),
            serde_json::json!({ "id": "none", "size_label": "—", "size_bytes": null }),
            serde_json::json!({ "id": "20", "size_label": "20 B", "size_bytes": 20 }),
            serde_json::json!({ "id": "0", "size_label": "0 B", "size_bytes": 0 }),
        ];
        sizes.sort_by(|a, b| compare_grid_rows(a, b, &size_col.key, Some(&size_col), false));
        let size_asc: Vec<&str> = sizes.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(size_asc, vec!["0", "20", "100", "none"]);

        sizes.sort_by(|a, b| compare_grid_rows(a, b, &size_col.key, Some(&size_col), true));
        let size_desc: Vec<&str> = sizes.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(size_desc, vec!["100", "20", "0", "none"]);

        // Legacy fallback when sort_by is None sorts by display key as before.
        let mut legacy = [
            serde_json::json!({ "created_label": "Nov 2, 2026", "created_sort": "2026-11-02" }),
            serde_json::json!({ "created_label": "Aug 5, 2026", "created_sort": "2026-08-05" }),
        ];
        legacy.sort_by(|a, b| compare_grid_rows(a, b, &default_col.key, Some(&default_col), false));
        assert_eq!(legacy[0]["created_label"], "Aug 5, 2026");
    }

    #[test]
    fn grid_window_matches_the_virtual_scroll_math_and_renders_all_rows_when_uncapped() {
        // Capped scroller (440px, unscrolled): the visible rows plus 12 rows of look-ahead.
        assert_eq!(grid_window(0.0, 440.0, 200), (0, 22));
        // Scrolled 100 rows down: 5 rows of look-behind.
        assert_eq!(grid_window(4400.0, 440.0, 200), (95, 117));
        // Never past the end, and nothing to render without rows.
        assert_eq!(grid_window(9_999_999.0, 440.0, 200), (200, 200));
        assert_eq!(grid_window(0.0, 440.0, 0), (0, 0));
        // D25 phones: an uncapped fill viewport is as tall as its rows, so every row renders.
        for len in [1usize, 6, 200] {
            let full = grid_fill_content_height(len) as f64;
            assert_eq!(grid_window(0.0, full, len), (0, len));
        }
    }

    #[test]
    fn fill_content_height_is_the_header_plus_whole_rows() {
        assert_eq!(grid_fill_content_height(0), 0);
        assert_eq!(grid_fill_content_height(1), 80);
        // The D25 five-row minimum.
        assert_eq!(grid_fill_content_height(5), 256);
        assert_eq!(grid_fill_content_height(200), 36 + 200 * 44);
    }

    #[test]
    fn cursor_keeps_its_row_through_an_empty_result_only_with_keep_state() {
        // Default (byte-identical to the old effect): an empty result resets to row 0.
        assert_eq!(grid_cursor_for_len(7, 0, false), 0);
        // D27: kept through the empty result...
        assert_eq!(grid_cursor_for_len(7, 0, true), 7);
        // ...and back unchanged when the rows return.
        assert_eq!(grid_cursor_for_len(7, 20, true), 7);
        // Always clamped to the last row when rows exist.
        assert_eq!(grid_cursor_for_len(7, 3, true), 2);
        assert_eq!(grid_cursor_for_len(7, 3, false), 2);
        assert_eq!(grid_cursor_for_len(0, 3, false), 0);
    }

    #[test]
    fn cursor_scroll_only_moves_a_scroller_when_the_row_leaves_it() {
        // Row 0 visible at the top: no change.
        assert_eq!(grid_cursor_scroll_top(0, 0, 440), None);
        // Row above the scrolled area: scroll up to it.
        assert_eq!(grid_cursor_scroll_top(3, 440, 440), Some(132));
        // Row near the bottom edge: keep one row of look-ahead below it.
        assert_eq!(grid_cursor_scroll_top(9, 0, 440), Some(9 * 44 + 88 - 440));
        assert_eq!(grid_cursor_scroll_top(5, 0, 440), None);
        // An uncapped (page-scrolled) viewport is not its own scroller.
        assert!(!grid_scrolls_itself(9_000, 9_000));
        assert!(!grid_scrolls_itself(9_001, 9_000));
        assert!(grid_scrolls_itself(9_000, 440));
    }

    #[test]
    fn cursor_below_head_lands_on_row_boundaries_in_both_directions() {
        // D41: a 36px header and a port of the header plus 9 whole rows (432px).
        let (head, client) = (36, 36 + 9 * 44);
        // Moving down: the cursor row's bottom lands on the port's bottom edge (no look-ahead), on a boundary.
        assert_eq!(grid_cursor_scroll_top_below_head(8, 0, client, head), None);
        assert_eq!(
            grid_cursor_scroll_top_below_head(9, 0, client, head),
            Some(44)
        );
        assert_eq!(
            grid_cursor_scroll_top_below_head(20, 44, client, head),
            Some(12 * 44)
        );
        for index in 9..200 {
            let top =
                grid_cursor_scroll_top_below_head(index, 0, client, head).expect("below the port");
            assert_eq!(top % 44, 0, "row {index}");
            // The row ends exactly on the port's bottom edge.
            assert_eq!(head + index as i32 * 44 + 44 - top, client);
        }
        // Moving up (ArrowUp, Home): the row's top lands right under the header.
        assert_eq!(
            grid_cursor_scroll_top_below_head(10, 12 * 44, client, head),
            Some(10 * 44)
        );
        assert_eq!(
            grid_cursor_scroll_top_below_head(0, 12 * 44, client, head),
            Some(0)
        );
        // A row partly under the header (after a free wheel scroll) comes out whole, top under the header.
        assert_eq!(
            grid_cursor_scroll_top_below_head(3, 3 * 44 + 10, client, head),
            Some(3 * 44)
        );
        // A row partly past the bottom edge comes up until its bottom is on the edge.
        assert_eq!(
            grid_cursor_scroll_top_below_head(11, 100, client, head),
            Some(12 * 44 - 9 * 44)
        );
        // Every row in the port, fully visible: no scroll.
        for index in 3..12 {
            assert_eq!(
                grid_cursor_scroll_top_below_head(index, 3 * 44, client, head),
                None
            );
        }
        // Moving up is the default rule; only the downward look-ahead differs.
        for scroll in [0, 44, 100, 528] {
            for index in 0..30 {
                let y = index as i32 * 44;
                if y < scroll {
                    assert_eq!(
                        grid_cursor_scroll_top_below_head(index, scroll, client, head),
                        grid_cursor_scroll_top(index, scroll, client)
                    );
                }
            }
        }
    }

    #[test]
    fn cursor_default_scroll_keeps_its_look_ahead() {
        // D41: without the opt-in the cursor scroll is unchanged: one row of look-ahead (`44i + 88 - height`).
        for client in [300, 432, 440, 608] {
            for scroll in [0, 44, 100, 528] {
                for index in 0..40usize {
                    let y = index as i32 * 44;
                    let expected = if y < scroll {
                        Some(y)
                    } else if y + 88 > scroll + client {
                        Some(y + 88 - client)
                    } else {
                        None
                    };
                    assert_eq!(grid_cursor_scroll_top(index, scroll, client), expected);
                }
            }
        }
        // The call site keeps the default unless the opt-in is set.
        let production = production_source();
        assert!(production.contains("} else if let Some(top) = if cursor_below_head {"));
        assert!(production
            .contains("grid_cursor_scroll_top(next, node.scroll_top(), node.client_height())"));
    }

    #[test]
    fn sub_out_of_description_drops_only_the_line_from_the_description() {
        // D43: the default keeps the line in the detail button's description, byte-identical.
        let plain = GridColumn::new("time", "Timestamp").with_sub("username");
        assert!(!plain.sub_undescribed);
        assert!(
            GridColumn::new("time", "Timestamp")
                .sub_out_of_description()
                .sub_undescribed
        );
        let spec = |describe: bool, tone: Option<&'static str>, tone_label: Option<String>| {
            col0_detail_spec(
                3,
                2,
                "Details · Dec 4".into(),
                "Dec 4".into(),
                Some("alex".into()),
                tone,
                tone_label,
                describe,
            )
        };
        let described = spec(true, None, None);
        assert_eq!(
            described.aria_describedby.as_deref(),
            Some("af-grid-3-r2-sub")
        );
        let quiet = spec(false, None, None);
        assert_eq!(quiet.aria_describedby, None);
        // Everything else is the same: the line keeps its id and text (the sr-only twin renders from `sub`).
        assert_eq!(
            Col0DetailSpec {
                aria_describedby: described.aria_describedby.clone(),
                ..quiet.clone()
            },
            described
        );
        assert_eq!(quiet.sub_id.as_deref(), Some("af-grid-3-r2-sub"));
        assert_eq!(quiet.sub.as_deref(), Some("alex"));
        // The renderer passes the spec's description through, and the grid sets the flag from the column only.
        let production = production_source();
        assert!(production.contains("aria-describedby=describedby"));
        assert!(production.contains("!column.sub_undescribed,"));
        let spec = col0_detail_spec(
            3,
            2,
            "n".into(),
            "v".into(),
            Some("alex".into()),
            Some("warn"),
            Some("Warning".into()),
            false,
        );
        assert_eq!(spec.aria_describedby.as_deref(), Some("af-grid-3-r2-tone"));
        assert_eq!(spec.sub_id.as_deref(), Some("af-grid-3-r2-sub"));
    }

    #[test]
    fn footer_and_no_match_opt_in_default_to_the_old_behaviour() {
        // Without the opt-in the footer shows whenever the grid has rows, even at 0 matches.
        assert!(grid_footer_visible(true, 0, false));
        assert!(grid_footer_visible(true, 12, false));
        assert!(!grid_footer_visible(false, 0, false));
        // D28: with the opt-in, no footer (row count + keyboard hint) at 0 matches.
        assert!(!grid_footer_visible(true, 0, true));
        assert!(grid_footer_visible(true, 1, true));
        assert!(!grid_footer_visible(false, 0, true));

        let plain = GridNoMatch::new("Users.noMatchTitle", "Users.noMatchHint");
        assert_eq!(plain.icon, None);
        assert_eq!(plain.title, "Users.noMatchTitle");
        assert_eq!(plain.hint, "Users.noMatchHint");
        let with_icon = plain.clone().icon(crate::IconName::Search);
        assert_eq!(with_icon.icon, Some(crate::IconName::Search));
        assert_eq!(with_icon.title, plain.title);
    }

    #[test]
    fn viewport_and_footer_classes_are_unchanged_by_the_round5_opt_ins() {
        assert_eq!(
            grid_viewport_class(false),
            "af-grid obs-scroller max-h-[440px] overflow-auto"
        );
        assert_eq!(
            grid_viewport_class(true),
            "af-grid af-grid-fill obs-scroller overflow-auto"
        );
        assert_eq!(grid_footer_class(false), "text-xs text-slate-400");
        assert_eq!(grid_footer_class(true), "sr-only");
        assert_eq!(grid_no_match_status_class(false, true, 0), "sr-only");
        assert_eq!(grid_no_match_status_class(false, false, 0), "sr-only");
        assert_eq!(
            grid_no_match_status_class(false, true, 3),
            "text-xs text-slate-400"
        );
        assert_eq!(grid_no_match_status_class(true, true, 3), "sr-only");
    }
}
/// Splits a grid footer summary ("{count} rows · Use ↑ ↓ to navigate") at its first
/// " · " into the count and the hint (which keeps the separator), when asked to.
fn split_footer_summary(split: bool, summary: &str) -> Option<(String, String)> {
    if !split {
        return None;
    }
    let at = summary.find(" · ")?;
    Some((summary[..at].to_owned(), summary[at..].to_owned()))
}

fn render_grid_footer_summary(selectable: bool, count: usize, split_footer_hint: bool) -> AnyView {
    let summary = ui_t_with(
        match (selectable, count) {
            (true, 1) => "Grid.footerSummaryOne",
            (true, _) => "Grid.footerSummary",
            (false, 1) => "Grid.readOnlyOne",
            (false, _) => "Grid.readOnly",
        },
        &[("count", &count.to_string())],
    );
    match split_footer_summary(split_footer_hint, &summary) {
        Some((count, hint)) => view! {
            <span class="af-grid-foot-count">{count}</span>
            <span class="af-grid-foot-hint">{hint}</span>
        }
        .into_any(),
        None => summary.into_any(),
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
    /// Opt-in: render the footer's row count and its keyboard hint in separate spans
    /// (`af-grid-foot-count`, `af-grid-foot-hint`) so a page can hide the hint on touch
    /// screens. The text is unchanged.
    #[prop(optional)]
    split_footer_hint: bool,
    /// v1 only: the externally selected record, matched against the row's `row_key` value
    /// (`aria-current` and `.af-v2-row-sel`). Unset selects nothing.
    #[prop(optional, into)]
    selected: Signal<Option<String>>,
    #[prop(optional)] fill: bool,
    #[prop(optional)] hide_footer: bool,
    #[prop(optional)] initial_sort: Option<(String, bool)>,
    /// D28: designed no-match state (icon, title, hint) and no footer at 0 matches.
    /// Implies `keep_state`.
    #[prop(optional)]
    no_match: Option<GridNoMatch>,
    /// D27: a zero-row result keeps the keyboard cursor and scroll position, so
    /// both come back unchanged when rows return (sort is always kept).
    #[prop(optional)]
    keep_state: bool,
    /// D41: the keyboard cursor's scroll counts the sticky header and keeps no look-ahead
    /// ([`grid_cursor_scroll_top_below_head`]): moving down, the cursor row's bottom lands on the port's
    /// bottom edge; moving up, its top lands right under the header. Off by default (unchanged scroll).
    #[prop(optional)]
    cursor_below_head: bool,
    /// Optional virtualized body row height (px) for tables whose wide cells wrap
    /// onto two lines. Defaults to `44`.
    #[prop(default = 44)]
    row_height: usize,
) -> impl IntoView {
    let row_height = row_height.max(44);
    let keep_state = keep_state || no_match.is_some();
    let has_no_match = no_match.is_some();
    let no_match = StoredValue::new(no_match);
    // v1 selection (`selected`) reads the row's value under `row_key`; empty selects nothing.
    let select_key = StoredValue::new(row_key.clone().unwrap_or_default());
    let scroll = RwSignal::new(0.0f64);
    let sort = RwSignal::new(initial_sort_state(initial_sort));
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
    // Card stacking belongs to the v1 markup; a `v2` grid never opts in.
    // Wait for connected layout once so detached initial mounts see CSS `--af-grid-adapt`,
    // then lock so subsequent resizes never call `getComputedStyle`.
    let adapt_settled = StoredValue::new(false);
    let adapts = Memo::new(move |previous: Option<&bool>| {
        if v2 {
            return false;
        }
        if adapt_settled.get_value() {
            return previous.copied().unwrap_or(false);
        }
        let Some(node) = viewport.get() else {
            return false;
        };
        if node.is_connected() {
            if grid_adapts(&node) {
                adapt_settled.set_value(true);
                return true;
            }
            if size.get() == (800.0, 440.0) {
                return false;
            }
            adapt_settled.set_value(true);
            return false;
        }
        size.track();
        false
    });
    let stacked = Memo::new(move |previous: Option<&bool>| {
        adapts.get()
            && grid_stacks_with_hysteresis(
                size.get().0,
                columns.with(Vec::len),
                previous.copied().unwrap_or(false),
            )
    });
    let sorted = Memo::new(move |_| {
        let (key, descending) = sort.get();
        let mut data = filtered.get();
        let sort_column =
            columns.with(|columns| columns.iter().find(|column| column.key == key).cloned());
        if !key.is_empty() {
            data.sort_by(|a, b| compare_grid_rows(a, b, &key, sort_column.as_ref(), descending));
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
            if !keep_state {
                focused.set(0);
            }
        } else if focused.get_untracked() >= len {
            focused.set(grid_cursor_for_len(
                focused.get_untracked(),
                len,
                keep_state,
            ));
        }
    });
    // D27: when rows return after a zero-row result, put the scroller back where
    // it was. `scroll` is frozen while empty (see `on:scroll`), so it still holds it.
    Effect::new(move |previous: Option<usize>| {
        let len = sorted.with(Vec::len);
        if keep_state && previous == Some(0) && len > 0 {
            let top = scroll.get_untracked();
            if top > 0.0 {
                let restore = move || {
                    if let Some(node) = viewport.try_get_untracked().flatten() {
                        if (node.scroll_top() as f64 - top).abs() >= 1.0 {
                            node.set_scroll_top(top as i32);
                        }
                    }
                };
                restore();
                // The wrapper may only become visible in this same update; retry
                // once layout has run.
                request_animation_frame(restore);
            }
        }
        len
    });
    let window = Memo::new(move |_| {
        let len = sorted.with(Vec::len);
        // Stacked cards have no fixed row height, so every row is drawn.
        if stacked.get() {
            return (0, len);
        }
        grid_window_with_height(scroll.get(), size.get().1, len, row_height)
    });
    if fill {
        // D25: expose the rows' full height so page CSS can shrink a fill grid to
        // its rows (`min-height: min(5 rows, content)`). CSSOM, not a style attribute.
        Effect::new(move |_| {
            let height = grid_fill_content_height(sorted.with(Vec::len));
            if let Some(node) = viewport.get() {
                let element: &web_sys::HtmlElement = &node;
                let _ = web_sys::HtmlElement::style(element)
                    .set_property("--af-grid-content-h", &format!("{height}px"));
            }
        });
    }
    Effect::new(move |_| {
        if !adapts.get() {
            return;
        }
        let is_stacked = stacked.get();
        if is_stacked {
            // Stacked cards never truncate `.af-grid-value` horizontally or re-measure on resize.
            request_animation_frame(move || {
                if let Some(node) = viewport.try_get_untracked().flatten() {
                    clear_clipped_values(&node);
                }
            });
            return;
        }
        size.track();
        window.track();
        sorted.track();
        locale.track();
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
            if fill && !grid_scrolls_itself(node.scroll_height(), node.client_height()) {
                // D25: an uncapped fill grid (phones) renders every row and the
                // page scrolls, so move the nearest scrolling ancestor instead.
                let row = format!("af-grid-{grid_id}-row-{next}");
                if let Ok(Some(element)) = node.query_selector(&format!("#{row}")) {
                    let options = web_sys::ScrollIntoViewOptions::new();
                    options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
                    element.scroll_into_view_with_scroll_into_view_options(&options);
                }
            } else if let Some(top) = if cursor_below_head {
                // The sticky header's height, measured (not a row: no row content counts).
                let head = node
                    .query_selector("thead")
                    .ok()
                    .flatten()
                    .and_then(|thead| thead.dyn_into::<web_sys::HtmlElement>().ok())
                    .map_or(36, |thead| thead.offset_height());
                grid_cursor_scroll_top_below_head(
                    next,
                    node.scroll_top(),
                    node.client_height(),
                    head,
                )
            } else if row_height == 44 {
                grid_cursor_scroll_top(next, node.scroll_top(), node.client_height())
            } else {
                grid_cursor_scroll_top_with_height(
                    next,
                    node.scroll_top(),
                    node.client_height(),
                    row_height as i32,
                )
            } {
                node.set_scroll_top(top);
            }
        }
    };

    let search_ph = Signal::derive(move || {
        search_placeholder
            .map(|p| p.get())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Grid.filterRows".to_string())
    });

    if v2 {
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
                                let col_attr = column.key.clone();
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
                                        data-grid-col=col_attr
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
                <SearchInput value=query placeholder=search_ph/>
            </Show>
            <div
                node_ref=viewport
                class=grid_viewport_class(fill)
                class:af-grid-stacked=move || stacked.get()
                class:af-grid-nomatch=move || {
                    has_no_match && has_rows.get() && sorted.with(Vec::is_empty)
                }
                on:scroll=move |_| {
                    // D27: a zero-row result clamps scrollTop to 0; don't record that.
                    if keep_state && sorted.with_untracked(Vec::is_empty) { return; }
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
                    aria-describedby=move || {
                        (hide_footer
                            && grid_footer_visible(has_rows.get(), sorted.with(Vec::len), has_no_match))
                            .then(|| format!("af-grid-{grid_id}-footer"))
                    }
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
                        <tr
                            role="row"
                            data-sort-label=move || stacked.get().then(|| ui_t("Grid.sortBy"))
                        >{move || columns.get().into_iter().map(|column| {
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
                                    class:af-grid-end=column.align_end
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
                                <svg width="1" height=move || (window.get().0 * row_height).to_string() class="block" aria-hidden="true"></svg>
                            </td>
                        </tr>
                        {move || {
                            let (start, end) = window.get();
                            sorted.with(|data| data[start..end].iter().cloned().enumerate().map(|(offset, row)| {
                                let index = start + offset;
                                let clicked_row = on_select.is_some().then(|| row.clone());
                                let row_key_stored = select_key
                                    .with_value(|key| precompute_row_key(&row, key))
                                    .map(StoredValue::new);
                                let is_external_selected = move || match row_key_stored {
                                    Some(stored) => stored.with_value(|actual| {
                                        selected.with(|sel| {
                                            precomputed_row_is_selected(
                                                Some(actual.as_str()),
                                                sel.as_deref(),
                                            )
                                        })
                                    }),
                                    None => false,
                                };
                                view! {
                                    <tr
                                        role="row"
                                        id=format!("af-grid-{grid_id}-row-{index}")
                                        aria-rowindex=index + 2
                                        aria-selected=move || (focused.get() == index).to_string()
                                        aria-current=move || is_external_selected().then_some("true")
                                        class:h-11=(row_height == 44)
                                        class:cursor-pointer=on_select.is_some()
                                        class:af-v2-row-sel=is_external_selected
                                        on:click=move |_| {
                                            focused.set(index);
                                            if let (Some(callback), Some(row)) =
                                                (on_select, clicked_row.as_ref())
                                            {
                                                callback.run(row.clone());
                                            }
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
                                            let current_locale = locale.get();
                                            let shown = cell_display(&row, &column, &current_locale);
                                            let empty = shown.is_empty();
                                            let value = if empty { af_web_core::format::EMPTY_VALUE.to_owned() } else { shown };
                                            let (sub, sub_parts) = cell_sub_with_parts(&row, &column, &current_locale);
                                            let has_sub = sub.is_some();
                                            let tone = cell_tone(&row, &column);
                                            let tone_label = tone.and_then(|_| cell_tone_label(&row, &column));
                                            let render_chip = !empty && cell_is_chip(&row, &column, &value);
                                            let chip_tone = if render_chip { cell_chip_tone(&row, &column) } else { None };
                                            let is_faint = cell_is_faint(&row, &column, &value);
                                            let body = if col_index == 0 && on_select.is_some() {
                                                // A `title_by` column names its row with the full value it shows on hover.
                                                let named = match column.title_key {
                                                    Some(_) if !empty => cell_title(&row, &column),
                                                    _ => value.clone(),
                                                };
                                                let name = format!("{} · {}", ui_t("Details"), named);
                                                let stamp = cell_timestamp_parts(&row, &column, &value, &current_locale);
                                                render_col0_detail(
                                                    grid_id,
                                                    index,
                                                    name,
                                                    value,
                                                    sub,
                                                    tone,
                                                    tone_label,
                                                    !column.sub_undescribed,
                                                    stamp,
                                                )
                                                .into_any()
                                            } else if on_select.is_none() && !empty && column.width == GridWidth::Wide && !has_sub && tone.is_none() && !render_chip {
                                                let detail = (column.label.clone(), value.clone());
                                                view! { <button type="button" class="af-grid-value truncate" aria-haspopup="dialog"
                                                    on:click=move |_| { cell_detail.set(detail.clone()); cell_open.set(true); }
                                                >{value}</button> }.into_any()
                                            } else if render_chip {
                                                view! {
                                                    <span class="af-v2-chip af-v2-chip--sm af-grid-chip" data-tone=chip_tone>{value}</span>
                                                }.into_any()
                                            } else if let Some(sub_text) = sub {
                                                let sub_title = sub_text.clone();
                                                let primary_title = tone_label.as_ref().map(|lbl| format!("{lbl}: {value}"));
                                                view! {
                                                    <span class="af-grid-stack">
                                                        <span class="af-grid-primary" title=primary_title>
                                                            {tone.map(|t| view! { <span class="af-v2-dot" data-tone=t aria-hidden="true"></span> })}
                                                            {tone_label.map(|lbl| view! { <span class="sr-only">{format!("{lbl}: ")}</span> })}
                                                            <span class="truncate">{value}</span>
                                                        </span>
                                                        <span class="af-grid-sub truncate" title=sub_title>{grid_sub_body(sub_text, sub_parts)}</span>
                                                    </span>
                                                }.into_any()
                                            } else if let Some(t) = tone {
                                                render_toned_cell(value, t, tone_label).into_any()
                                            } else if cell_uses_label_span(&column, empty) {
                                                view! { <span class="af-grid-label">{value}</span> }.into_any()
                                            } else if let Some(parts) = cell_timestamp_parts(&row, &column, &value, &current_locale) {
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
                                                    class:af-grid-mono=column.mono
                                                    class:af-grid-faint=is_faint
                                                    class:af-grid-lead=column.lead
                                                    class:af-grid-end=column.align_end
                                                    class:af-grid-has-sub=has_sub
                                                    title=cell_title(&row, &column)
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
                                <svg width="1" height=move || (sorted.with(Vec::len).saturating_sub(window.get().1) * row_height).to_string() class="block" aria-hidden="true"></svg>
                            </td>
                        </tr>
                    </tbody>
                </table>
                <Show when=move || sorted.with(Vec::is_empty)>
                    {match no_match.get_value() {
                        None => view! {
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
                        }.into_any(),
                        Some(custom) => view! {
                            <div class="af-grid-empty">
                                <Show
                                    when=move || has_rows.get()
                                    fallback=|| view! { <crate::EmptyState title="Grid.noRows" /> }
                                >
                                    {match custom.icon {
                                        Some(icon) => view! {
                                            <crate::EmptyState
                                                icon=icon
                                                title=custom.title.clone()
                                                description=custom.hint.clone()
                                            />
                                        }.into_any(),
                                        None => view! {
                                            <crate::EmptyState
                                                title=custom.title.clone()
                                                description=custom.hint.clone()
                                            />
                                        }.into_any(),
                                    }}
                                </Show>
                            </div>
                        }.into_any(),
                    }}
                </Show>
            </div>
            {if has_no_match {
                let selectable = on_select.is_some();
                view! {
                    <p
                        id=move || {
                            (hide_footer
                                && grid_footer_visible(
                                    has_rows.get(),
                                    sorted.with(Vec::len),
                                    true,
                                ))
                            .then(|| format!("af-grid-{grid_id}-footer"))
                        }
                        role="status"
                        class=move || {
                            grid_no_match_status_class(
                                hide_footer,
                                has_rows.get(),
                                sorted.with(Vec::len),
                            )
                        }
                    >
                        {move || {
                            if !has_rows.get() {
                                return String::new().into_any();
                            }
                            let count = sorted.with(Vec::len);
                            if count == 0 {
                                ui_t_with(
                                    "{count} matching records",
                                    &[("count", "0")],
                                )
                                .into_any()
                            } else {
                                render_grid_footer_summary(selectable, count, split_footer_hint)
                            }
                        }}
                    </p>
                }
                .into_any()
            } else {
                let selectable = on_select.is_some();
                view! {
                    <Show when=move || grid_footer_visible(has_rows.get(), sorted.with(Vec::len), false)>
                        <p
                            id=hide_footer.then(|| format!("af-grid-{grid_id}-footer"))
                            class=grid_footer_class(hide_footer)
                        >
                            {move || render_grid_footer_summary(selectable, sorted.with(Vec::len), split_footer_hint)}
                        </p>
                    </Show>
                }
                .into_any()
            }}
            <Show when=move || on_select.is_none() && columns.with(|cols| cols.iter().any(|column| column.width == GridWidth::Wide))>
                <crate::Modal open=cell_open title=Signal::derive(move || cell_detail.with(|(label, _)| label.clone()))>
                    <p class="whitespace-pre-wrap break-words">{move || cell_detail.with(|(_, text)| text.clone())}</p>
                </crate::Modal>
            </Show>
        </div>
    }.into_any()
}
