use super::*;
use crate::tabs::mcbrowser::fx_icons::{file_icon_for, split_extension, FxIcon, FxIconName};

pub(super) fn highlight_stem(stem: &str, query: &str) -> Vec<(String, bool)> {
    let trimmed = query.trim();
    if trimmed.is_empty() || stem.is_empty() {
        return vec![(stem.to_owned(), false)];
    }
    let stem_lower = stem.to_ascii_lowercase();
    let needle = if stem_lower.contains(&trimmed.to_ascii_lowercase()) {
        trimmed.to_ascii_lowercase()
    } else if let Some(tok) = trimmed
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_'))
        .filter(|w| w.len() >= 2)
        .find(|w| stem_lower.contains(&w.to_ascii_lowercase()))
    {
        tok.to_ascii_lowercase()
    } else {
        return vec![(stem.to_owned(), false)];
    };
    if needle.is_empty() || stem_lower.len() != stem.len() {
        return vec![(stem.to_owned(), false)];
    }
    let mut parts = Vec::new();
    let mut start = 0usize;
    while let Some(rel) = stem_lower[start..].find(&needle) {
        let hit = start + rel;
        let end = hit + needle.len();
        if !stem.is_char_boundary(hit) || !stem.is_char_boundary(end) {
            return vec![(stem.to_owned(), false)];
        }
        if hit > start {
            parts.push((stem[start..hit].to_owned(), false));
        }
        parts.push((stem[hit..end].to_owned(), true));
        start = end;
    }
    if start < stem.len() {
        parts.push((stem[start..].to_owned(), false));
    }
    if parts.is_empty() {
        vec![(stem.to_owned(), false)]
    } else {
        parts
    }
}

/// The longest text after a name's last dot that is still shown as an extension, dot not
/// counted (WO-LF).
const MAX_SHOWN_EXTENSION_CHARS: usize = 10;

/// Splits a file name for the headers and grid captions, which cut a long name inside the stem
/// and keep the extension after the "…" (WO-LF). The split is `split_extension`'s, but the
/// extension is kept only when it looks like one: the text after the last dot has no white space
/// and is at most 10 characters. Otherwise the whole name is the stem, so a long name is cut at
/// its end and its start stays visible ("Meeting notes 12.3 with the…"). The fitters add the
/// third rule, on width (`stem_fit::keeps_extension`).
pub(super) fn split_display_name(name: &str) -> (&str, &str) {
    let (stem, ext) = split_extension(name);
    let last = ext.rsplit('.').next().unwrap_or_default();
    if ext.is_empty()
        || last.chars().any(char::is_whitespace)
        || last.chars().count() > MAX_SHOWN_EXTENSION_CHARS
    {
        (name, "")
    } else {
        (stem, ext)
    }
}

/// Unique ids for the name label / sub-line pairs a row or tile references with
/// `aria-labelledby` / `aria-describedby` (rows remount per path, so a counter is enough).
fn next_entry_dom_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ENTRY_ID: AtomicU64 = AtomicU64::new(1);
    format!(
        "mcb-entry-{}",
        NEXT_ENTRY_ID.fetch_add(1, Ordering::Relaxed)
    )
}

fn highlight_view(stem: &str, query: &str) -> AnyView {
    highlight_stem(stem, query)
        .into_iter()
        .map(|(chunk, matched)| {
            if matched {
                view! { <mark class="af-mcb-mark">{chunk}</mark> }.into_any()
            } else {
                view! { {chunk} }.into_any()
            }
        })
        .collect_view()
        .into_any()
}

/// A tile's date without the time (`Dec 3`, or `Jul 31, 2025` in another year), so the grid
/// meta stays one line; list rows keep the full date and time (WO-r4 B1.4). Non-timestamps
/// pass through unchanged, like `fmt_time` (WO-r5 B1.10: the formatting is
/// `af_web_core::format::format_date_ms`).
fn tile_date(context: AppContext, raw: &str) -> String {
    tile_date_in(&crate::tabs::l10n::locale(context), raw)
}

fn tile_date_in(locale: &str, raw: &str) -> String {
    use af_web_core::format::{format_date_ms, looks_like_timestamp};
    if !looks_like_timestamp(raw) {
        return raw.to_owned();
    }
    match af_web_core::charts::parse_utc_timestamp_str_ms(raw) {
        Some(ms) => format_date_ms(ms, locale),
        None => raw.to_owned(),
    }
}

fn kind_key(row: &Value) -> &'static str {
    if row["kind"] == "directory" {
        "Directory"
    } else if row["kind"] == "symlink" {
        "Link"
    } else {
        "File"
    }
}

fn is_dir_entry(row: &Value) -> bool {
    row["kind"] == "directory" || (row["kind"] == "symlink" && row["target_kind"] == "directory")
}

#[component]
pub(super) fn EntryRow(
    row: Value,
    selected: RwSignal<BTreeSet<String>>,
    policy: ApiResource,
    search_data: RwSignal<Option<Value>>,
    search_query: RwSignal<String>,
    open_entry: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let can = move |permission: &str| {
        crate::tabs::contracts::decode::<crate::tabs::contracts::McBrowserPolicy>(
            &policy.data.get(),
        )
        .permissions
        .get(permission)
        .copied()
        .unwrap_or(false)
    };
    let row = StoredValue::new(row);
    let is_dir = row.with_value(is_dir_entry);
    let is_raw_dir = row.with_value(|r| r["kind"] == "directory");
    let row_name = row.with_value(|r| text(r, "name"));
    let row_path = row.with_value(|r| text(r, "path"));
    let row_size = row.with_value(|r| r["size"].as_u64().unwrap_or(0));
    let row_modified = row.with_value(|r| text(r, "modified"));
    let kind_label_key = row.with_value(kind_key);
    let icon = file_icon_for(&row_name, is_dir);
    let (stem, ext) = if is_dir {
        (row_name.clone(), String::new())
    } else {
        let (s, e) = split_extension(&row_name);
        (s.to_owned(), e.to_owned())
    };
    let encoded_path = (!is_raw_dir).then(|| encode(&row_path));
    let select_path = row_path.clone();
    let is_selected =
        Memo::new(move |_| selected.with(|selection| selection.contains(&select_path)));
    let select_name = row_name.clone();
    let toggle_path = row_path.clone();
    let download_name = row_name.clone();
    let mod_for_mobile = row_modified.clone();
    let mod_for_col = row_modified.clone();
    let dom_id = next_entry_dom_id();
    let label_id = format!("{dom_id}-name");
    let sub_id = format!("{dom_id}-sub");
    let sub_id_search = sub_id.clone();
    let folder_sub = {
        let p = parent(&row_path);
        if p.is_empty() {
            String::new()
        } else {
            p.split('/').collect::<Vec<_>>().join(" / ")
        }
    };

    view! {
        <tr
            class=if is_dir { "af-fx-dir" } else { "" }
            data-selected=move || is_selected.get().then_some("true")
        >
            <td class="c-check">
                <label class="af-fx-hit">
                    <input
                        type="checkbox"
                        class="af-fx-cb"
                        aria-label={
                            let name = select_name.clone();
                            move || tt_with(context, "Select {name}", &[("name", &name)])
                        }
                        prop:checked=move || is_selected.get()
                        on:change={
                            let target = toggle_path.clone();
                            move |event| {
                                let checked = event_target_checked(&event);
                                let target = target.clone();
                                selected.update(|selection| {
                                    if checked {
                                        selection.insert(target);
                                    } else {
                                        selection.remove(&target);
                                    }
                                });
                            }
                        }
                    />
                </label>
            </td>
            <td class="c-name">
                // The accessible name stays exactly "{Kind} {name}" (aria-labelledby on the label).
                // Only the search-result folder line, visible at every width, is the control's
                // description; the phone size·date line is plain cell text after the control
                // (absent on desktop, where the Size and Modified cells carry it) (WO-r4 B1.3).
                <button
                    type="button"
                    class="af-fx-name"
                    disabled=move || !can("read")
                    aria-labelledby=label_id.clone()
                    aria-describedby=move || search_data.with(Option::is_some).then(|| sub_id_search.clone())
                    on:click=move |_| open_entry.run(row.get_value())
                >
                    <FxIcon name=icon />
                    <span class="af-fx-name-stack">
                        <span class="af-fx-name-label" id=label_id.clone()>
                            <span class="af-fx-sr">
                                {move || format!("{} ", tt(context, kind_label_key))}
                            </span>
                            <span>
                                {
                                    let stem = stem.clone();
                                    move || {
                                        let active_query = if search_data.with(Option::is_some) {
                                            search_query.get()
                                        } else {
                                            String::new()
                                        };
                                        highlight_view(&stem, &active_query)
                                    }
                                }
                                <Show when={
                                    let has_ext = !ext.is_empty();
                                    move || has_ext
                                }>
                                    <span class="af-fx-ext">{ext.clone()}</span>
                                </Show>
                            </span>
                        </span>
                        <Show
                            when=move || search_data.with(Option::is_some)
                            // Empty phone-only slot: keeps the icon centred against the name and
                            // the size·date line that sits over it from outside the control.
                            fallback=|| view! { <span class="af-mcb-name-slot"></span> }
                        >
                            <span class="af-fx-name-sub" id=sub_id.clone()>
                                {
                                    let folder_sub = folder_sub.clone();
                                    move || {
                                        if folder_sub.is_empty() {
                                            tt(context, "McBrowser.workspace")
                                        } else {
                                            folder_sub.clone()
                                        }
                                    }
                                }
                            </span>
                        </Show>
                    </span>
                </button>
                <Show when=move || search_data.with(Option::is_none)>
                    <span class="af-fx-name-sub af-fx-name-sub--mobile af-mcb-row-meta af-fx-num">
                        {
                            let modified = mod_for_mobile.clone();
                            move || {
                                let formatted = crate::tabs::l10n::fmt_time(context, &modified);
                                let lead = if is_raw_dir {
                                    tt(context, "Folder")
                                } else {
                                    bytes(row_size)
                                };
                                if formatted.is_empty() {
                                    lead
                                } else {
                                    format!("{lead} · {formatted}")
                                }
                            }
                        }
                    </span>
                </Show>
            </td>
            <td class="c-size af-fx-num">
                {if is_raw_dir {
                    "—".to_owned()
                } else {
                    bytes(row_size)
                }}
            </td>
            <td class="c-mod af-fx-num">
                {move || crate::tabs::l10n::fmt_time(context, &mod_for_col)}
            </td>
            <td class="c-act">
                {encoded_path.map(|encoded| {
                    let dl_name = download_name.clone();
                    view! {
                        <Show when=move || can("download")>
                            <span class="af-fx-row-act">
                                <a
                                    class="af-v2-icon-btn af-v2-icon-btn--sm af-fx-reveal"
                                    href={
                                        let encoded = encoded.clone();
                                        move || {
                                            context.active_server_id.track();
                                            mcbrowser_download_url_encoded(&encoded)
                                        }
                                    }
                                    download
                                    aria-label={
                                        let name = dl_name.clone();
                                        move || tt_with(context, "Download {name}", &[("name", &name)])
                                    }
                                    title=move || tt(context, "Common.download")
                                >
                                    <FxIcon name=FxIconName::Download />
                                </a>
                            </span>
                        </Show>
                    }
                })}
            </td>
        </tr>
    }
}

#[component]
pub(super) fn EntryTile(
    row: Value,
    selected: RwSignal<BTreeSet<String>>,
    policy: ApiResource,
    search_data: RwSignal<Option<Value>>,
    search_query: RwSignal<String>,
    open_entry: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let can = move |permission: &str| {
        crate::tabs::contracts::decode::<crate::tabs::contracts::McBrowserPolicy>(
            &policy.data.get(),
        )
        .permissions
        .get(permission)
        .copied()
        .unwrap_or(false)
    };
    let row = StoredValue::new(row);
    let meta_id = format!("{}-meta", next_entry_dom_id());
    let thumb_failed = RwSignal::new(false);
    let is_dir = row.with_value(is_dir_entry);
    let is_raw_dir = row.with_value(|r| r["kind"] == "directory");
    let row_name = row.with_value(|r| text(r, "name"));
    let row_path = row.with_value(|r| text(r, "path"));
    let row_size = row.with_value(|r| r["size"].as_u64().unwrap_or(0));
    let row_modified = row.with_value(|r| text(r, "modified"));
    let kind_label_key = row.with_value(kind_key);
    let icon = file_icon_for(&row_name, is_dir);
    let encoded_path = (!is_raw_dir).then(|| encode(&row_path));
    let thumb_path =
        (!is_raw_dir && media_kind(&row_path) == "image" && row_size <= MAX_THUMBNAIL_SOURCE_BYTES)
            .then(|| encode(&row_path));
    let select_path = row_path.clone();
    let is_selected =
        Memo::new(move |_| selected.with(|selection| selection.contains(&select_path)));
    let toggle_path = row_path.clone();
    let select_name = row_name.clone();
    let download_name = row_name.clone();
    let thumb_alt = row_name.clone();
    // Stem and extension are separate spans so a long name truncates inside the stem and keeps
    // its extension ("atlas-cluster-pol….yaml"); folders and extensionless names are all stem
    // (WO-r5 B1.5). The label's text is still the full name.
    let (tile_stem, tile_ext) = if is_dir {
        (row_name.clone(), String::new())
    } else {
        let (s, e) = split_display_name(&row_name);
        (s.to_owned(), e.to_owned())
    };
    let title_name = row_name.clone();
    let aria_name = row_name.clone();
    // The extension follows the ellipsis with no gap (WO-r6 B1.1): `stem_fit` fits the label
    // after the grid renders (one effect in the workspace, not one per tile), on resize, on
    // scroll and when search highlighting re-renders the stem.
    let folder_sub = {
        let p = parent(&row_path);
        if p.is_empty() {
            String::new()
        } else {
            p.split('/').collect::<Vec<_>>().join(" / ")
        }
    };

    view! {
        <div
            class=if is_dir { "af-mcb-tile af-fx-dir" } else { "af-mcb-tile" }
            data-selected=move || is_selected.get().then_some("true")
        >
            // Decorative click target: not focusable, so a dialog opened from it restores focus
            // to a real control; keyboard and screen-reader users use the name button.
            <div
                class="af-mcb-thumb"
                aria-hidden="true"
                data-disabled=move || (!can("read")).then_some("true")
                on:click=move |_| {
                    if can("read") {
                        open_entry.run(row.get_value());
                    }
                }
            >
                {match thumb_path {
                    Some(encoded) => {
                        let alt = thumb_alt.clone();
                        view! {
                            <Show
                                when=move || can("read") && !thumb_failed.get()
                                fallback=move || view! { <FxIcon name=icon /> }
                            >
                                <img
                                    src={
                                        let encoded = encoded.clone();
                                        move || {
                                            context.active_server_id.track();
                                            mcbrowser_preview_thumb_url_encoded(&encoded)
                                        }
                                    }
                                    alt=alt.clone()
                                    loading="lazy"
                                    decoding="async"
                                    data-testid="mcbrowser-grid-thumb"
                                    on:error=move |_| thumb_failed.set(true)
                                />
                            </Show>
                        }
                        .into_any()
                    }
                    None => view! { <FxIcon name=icon /> }.into_any(),
                }}
            </div>
            <div class="af-mcb-tile-foot">
                <label class="af-fx-hit">
                    <input
                        type="checkbox"
                        class="af-fx-cb"
                        aria-label={
                            let name = select_name.clone();
                            move || tt_with(context, "Select {name}", &[("name", &name)])
                        }
                        prop:checked=move || is_selected.get()
                        on:change={
                            let target = toggle_path.clone();
                            move |event| {
                                let checked = event_target_checked(&event);
                                let target = target.clone();
                                selected.update(|selection| {
                                    if checked {
                                        selection.insert(target);
                                    } else {
                                        selection.remove(&target);
                                    }
                                });
                            }
                        }
                    />
                </label>
                // One-line name: the stem shrinks with an ellipsis next to the extension; the full
                // name is the tooltip (WO-r4 B1.4, WO-r5 B1.5). The stem is a block-level span, and
                // browsers put a space between it and the extension when they compute a name from
                // content, so the accessible name "{Kind} {name}" is given explicitly.
                <button
                    type="button"
                    class="af-fx-name"
                    disabled=move || !can("read")
                    aria-label={
                        let name = aria_name.clone();
                        move || format!("{} {name}", tt(context, kind_label_key))
                    }
                    aria-describedby=meta_id.clone()
                    title=title_name.clone()
                    on:click=move |_| open_entry.run(row.get_value())
                >
                    <span class="af-fx-name-label">
                        <span class="af-fx-sr">
                            {move || format!("{} ", tt(context, kind_label_key))}
                        </span>
                        <span class="af-mcb-tile-stem">
                            {move || {
                                let active_query = if search_data.with(Option::is_some) {
                                    search_query.get()
                                } else {
                                    String::new()
                                };
                                highlight_view(&tile_stem, &active_query)
                            }}
                        </span>
                        {(!tile_ext.is_empty())
                            .then(|| view! { <span class="af-mcb-tile-ext">{tile_ext.clone()}</span> })}
                    </span>
                </button>
                // Readable meta line outside the name button: one text run (size · date without
                // the time; the folder in search results), also linked as the button's
                // description. One line (`nowrap`), so no unit wraps on its own.
                <span class="af-mcb-tile-meta af-fx-num" id=meta_id.clone()>
                    {move || {
                        if search_data.with(Option::is_some) && !folder_sub.is_empty() {
                            folder_sub.clone()
                        } else {
                            let formatted = tile_date(context, &row_modified);
                            let size = bytes(row_size);
                            if is_raw_dir {
                                formatted
                            } else if formatted.is_empty() {
                                size
                            } else {
                                format!("{size} · {formatted}")
                            }
                        }
                    }}
                </span>
                {encoded_path.map(|encoded| {
                    let dl_name = download_name.clone();
                    view! {
                        <Show when=move || can("download")>
                            <a
                                class="af-v2-icon-btn af-v2-icon-btn--sm af-fx-reveal af-mcb-tile-dl"
                                href={
                                    let encoded = encoded.clone();
                                    move || {
                                        context.active_server_id.track();
                                        mcbrowser_download_url_encoded(&encoded)
                                    }
                                }
                                download
                                aria-label={
                                    let name = dl_name.clone();
                                    move || tt_with(context, "Download {name}", &[("name", &name)])
                                }
                                title=move || tt(context, "Common.download")
                            >
                                <FxIcon name=FxIconName::Download />
                            </a>
                        </Show>
                    }
                })}
            </div>
        </div>
    }
}

/// Grid captions keep the extension directly after the ellipsis (WO-r6 B1.1).
///
/// `text-overflow` cuts the stem at a glyph boundary, but the stem box keeps its full flexed
/// width, so up to a glyph of empty space was left between "…" and the extension (no CSS sizing
/// follows where the cut lands). After layout, each truncated stem gets a `max-width` of the
/// characters that fit plus the ellipsis, so its box ends at the "…" and the extension follows
/// with no gap. Stems that fit, and names without an extension, get no `max-width`.
///
/// Only tiles within a screen of the viewport are fitted (WO-r7 B1.1); a tile further away is
/// fitted when it scrolls near. The tiles are in DOM order by row, so a binary search over the
/// live stem collection finds that range in a few reads. A `WeakSet` marks labels fitted for
/// their current size. The fitter follows the grid element, not the data (WO-r8 B1.1). The range
/// is fitted:
/// - in the animation frame after a `.af-mcb-grid` element is created, whatever created it (a
///   view switch, a sub-tab round trip, an error then a retry with the same rows): the
///   `track_grid` directive on the element calls `refresh`, moves the `ResizeObserver` to it,
///   and releases it again when the element is removed, so a detached grid can be collected;
/// - in the next animation frame after the grid's rows or search highlighting change (one
///   workspace effect calls `refresh`, before that frame paints), and from the `ResizeObserver`
///   on the grid (every width change, and the grid coming back into view);
/// - from a window `resize` listener: a taller viewport brings tiles near without any scroll or
///   grid width change;
/// - from a capturing `scroll` listener, which runs before that frame's layout and paint, so a
///   tile that scrolls into view paints fitted too (the screen of margin keeps this small);
/// - after a web-font load.
///
/// Reads (rects) are all done before the writes (`max-width`), and the writes never change the
/// grid's size, so the observer does not loop. Costs (WO-r7 B1.1): mounting or unmounting a tile
/// costs the fitter nothing (no per-tile effect, observer entry or list); a name that fits with
/// no `max-width` to remove is skipped after two rect reads, and a cut name costs about three range
/// measurements (`fit_count`). Only the tiles near the viewport are written, so the grid is not
/// laid out a second time in full.
pub(super) mod stem_fit {
    use std::cell::RefCell;
    use wasm_bindgen::{closure::Closure, prelude::wasm_bindgen, JsCast, JsValue};
    use web_sys::{DomRect, Element, HtmlElement, Node};

    // `Range` is not among the workspace's web-sys features (Cargo.toml is not B1's), so the
    // few methods the fitter uses are bound here directly: one wasm→JS call each.
    #[wasm_bindgen]
    extern "C" {
        /// `Document`, seen through `createRange`.
        type RangeFactory;
        type TextRange;
        #[wasm_bindgen(method, js_name = createRange)]
        fn create_range(this: &RangeFactory) -> TextRange;
        #[wasm_bindgen(method, catch, js_name = setStart)]
        fn set_start(this: &TextRange, node: &Node, offset: u32) -> Result<(), JsValue>;
        #[wasm_bindgen(method, catch, js_name = setEnd)]
        fn set_end(this: &TextRange, node: &Node, offset: u32) -> Result<(), JsValue>;
        #[wasm_bindgen(method, js_name = getBoundingClientRect)]
        fn bounding_rect(this: &TextRange) -> DomRect;
        #[wasm_bindgen(method, js_name = getElementsByClassName)]
        fn live_by_class(this: &RangeFactory, name: &str) -> LiveCollection;
        /// A live `HTMLCollection` (the `HtmlCollection` web-sys feature is off too).
        type LiveCollection;
        #[wasm_bindgen(method, getter)]
        fn length(this: &LiveCollection) -> u32;
        #[wasm_bindgen(method)]
        fn item(this: &LiveCollection, index: u32) -> Option<Element>;
    }

    /// Every tile's stem, in document order (= row order); a tile has exactly one.
    const STEM_CLASS: &str = "af-mcb-tile-stem";

    /// Set (to `END_CUT_VALUE`) on a cut caption, or header title, whose extension is too wide to
    /// keep (`keeps_extension`): the CSS then lays the stem and extension out as one line of
    /// text and cuts the whole name at its end with "…", so its start stays visible (WO-LF).
    pub(in crate::tabs::mcbrowser) const END_CUT_ATTR: &str = "data-fx-cut";
    pub(in crate::tabs::mcbrowser) const END_CUT_VALUE: &str = "end";

    /// Whether a cut name keeps an extension `ext_width` px wide after its "…" in a title
    /// `title_width` px wide: only when the extension takes at most two-thirds of the title, so
    /// the stem keeps at least a third (WO-LF follow-up). Every ordinary extension passes this
    /// backstop, even ".tar.gz" in a 113px phone caption; a wider one would leave too little of
    /// the stem, or none, so the name is cut at its end instead.
    pub(in crate::tabs::mcbrowser) fn keeps_extension(ext_width: f64, title_width: f64) -> bool {
        title_width > 0.0 && ext_width * 3.0 <= title_width * 2.0
    }

    /// The largest `k` in `0..n` with `width(k) + ellipsis <= available`, where `width(k)` is the
    /// width of the first `k` characters (`width(0) == 0`, growing with `k`); `None` when all `n`
    /// characters fit without an ellipsis.
    ///
    /// Each `width` call is a DOM range measurement, so the search starts from the proportional
    /// estimate (`available / width(n)` of the characters), gallops from there to bracket the
    /// answer and only then bisects: about three measurements for an ordinary name instead of
    /// one per halving (WO-r7 B1.1).
    pub(in crate::tabs::mcbrowser) fn fit_count(
        n: usize,
        available: f64,
        ellipsis: f64,
        width: impl Fn(usize) -> f64,
    ) -> Option<usize> {
        let total = width(n);
        if total <= available + 0.01 {
            return None;
        }
        let fits = |count: usize| count == 0 || width(count) + ellipsis <= available;
        let estimate = if total > 0.0 {
            ((available - ellipsis).max(0.0) / total * n as f64).floor() as usize
        } else {
            0
        };
        let estimate = estimate.min(n - 1);
        // Bracket the answer: `lo` always fits, `hi` never does (width(n) > available).
        let (mut lo, mut hi);
        let mut step = 1usize;
        if fits(estimate) {
            lo = estimate;
            hi = n;
            while lo + step < n {
                if fits(lo + step) {
                    lo += step;
                    step *= 2;
                } else {
                    hi = lo + step;
                    break;
                }
            }
        } else {
            hi = estimate;
            lo = 0;
            while hi > step {
                if fits(hi - step) {
                    lo = hi - step;
                    break;
                }
                hi -= step;
                step *= 2;
            }
        }
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(lo)
    }

    struct Fitter {
        /// Watches the grid (`.af-mcb-grid`), not each tile: tile widths follow the grid's.
        observer: web_sys::ResizeObserver,
        /// The grid element on the page (`track_grid`); `None` once it is removed, so the fitter
        /// keeps no detached grid alive.
        grid: Option<Element>,
        /// Its width at the last fit: only a width change makes the fitted labels stale.
        /// `UNMEASURED` for a grid created since the last frame.
        grid_width: i32,
        /// Counts `track_grid` calls: a removed grid releases the fitter only if no newer grid
        /// has replaced it meanwhile.
        mount: u64,
        /// The "…" width for a stem font (`ellipsis_key`). Measuring it adds and removes a probe
        /// element, which made Gecko lay out the whole grid again twice, so it is measured once
        /// per font, not once per fit.
        ellipsis: Option<(String, f64)>,
        /// Every tile stem in the document, kept current by the browser.
        stems: LiveCollection,
        /// Labels fitted for their current size and text; dropped on a resize, a search re-render
        /// or a font load. Weak, so unmounted tiles need no bookkeeping.
        done: js_sys::WeakSet,
        frame_requested: bool,
        _on_resize: Closure<dyn FnMut(js_sys::Array)>,
        _on_scroll: Closure<dyn FnMut(JsValue)>,
        _on_window_resize: Closure<dyn FnMut(JsValue)>,
    }

    /// `Fitter::grid_width` of a grid not laid out yet; no real width matches it.
    const UNMEASURED: i32 = -1;

    thread_local! {
        static FITTER: RefCell<Option<Fitter>> = const { RefCell::new(None) };
    }

    fn with_fitter<R>(f: impl FnOnce(&mut Fitter) -> R) -> Option<R> {
        FITTER.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = create();
            }
            slot.as_mut().map(f)
        })
    }

    /// Drops the fitted marks when the grid's width changed since the last fit. A height change
    /// (rows added, a taller window) leaves the fits valid; the grid coming back from
    /// `display: none` changes the width from 0.
    fn sync_grid_width() {
        with_fitter(|fitter| {
            let width = fitter.grid.as_ref().map_or(0, Element::client_width);
            if width != fitter.grid_width {
                fitter.grid_width = width;
                fitter.done = js_sys::WeakSet::new();
            }
        });
    }

    fn create() -> Option<Fitter> {
        let window = web_sys::window()?;
        let document = window.document()?;
        // The grid changed size: every tile width may have changed. Layout is clean here.
        let on_resize = Closure::<dyn FnMut(js_sys::Array)>::new(|_: js_sys::Array| {
            sync_grid_width();
            fit_near();
        });
        let observer = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()).ok()?;
        // Scroll events do not bubble; capturing on the document sees `#main-content` and any
        // other scroller. Scrolling does not invalidate layout, so the reads stay cheap.
        let on_scroll = Closure::<dyn FnMut(JsValue)>::new(|_| fit_near());
        let _ = document.add_event_listener_with_callback_and_bool(
            "scroll",
            on_scroll.as_ref().unchecked_ref(),
            true,
        );
        // The near zone follows the viewport height (WO-r8 B1.1): a taller window, a docked
        // DevTools pane closing or a phone's browser bar sliding away brings tiles near with no
        // scroll and no grid width change. `resize` runs before that frame's layout and paint;
        // labels already fitted for their size are skipped.
        let on_window_resize = Closure::<dyn FnMut(JsValue)>::new(|_| {
            sync_grid_width();
            fit_near();
        });
        let _ = window
            .add_event_listener_with_callback("resize", on_window_resize.as_ref().unchecked_ref());
        refit_after_font_loads(&document);
        Some(Fitter {
            observer,
            stems: document
                .unchecked_ref::<RangeFactory>()
                .live_by_class(STEM_CLASS),
            done: js_sys::WeakSet::new(),
            grid: None,
            grid_width: 0,
            mount: 0,
            ellipsis: None,
            frame_requested: false,
            _on_resize: on_resize,
            _on_scroll: on_scroll,
            _on_window_resize: on_window_resize,
        })
    }

    /// Glyph widths change when the web font replaces the fallback, without any size change for
    /// the observer to see. `loadingdone` fires each time a font load finishes after this point;
    /// fonts that finished earlier are already in the layout the first fit measures. (Not
    /// `fonts.ready`: when the fonts are already loaded it resolves at once and refitted every
    /// tile a second time, and reading it while tiles mount flushed style and layout for the
    /// whole new grid.)
    fn refit_after_font_loads(document: &web_sys::Document) {
        let Ok(fonts) = js_sys::Reflect::get(document, &JsValue::from_str("fonts")) else {
            return;
        };
        if fonts.is_undefined() || fonts.is_null() {
            return;
        }
        let on_loaded = Closure::<dyn FnMut(JsValue)>::new(|_| {
            with_fitter(|fitter| {
                fitter.done = js_sys::WeakSet::new();
                fitter.ellipsis = None;
            });
            fit_near();
        });
        let _ = fonts
            .unchecked_ref::<web_sys::EventTarget>()
            .add_event_listener_with_callback("loadingdone", on_loaded.as_ref().unchecked_ref());
        on_loaded.forget();
    }

    /// `use:track_grid` on the `.af-mcb-grid` element (WO-r8 B1.1). It runs when the element is
    /// created, whatever re-created it, before the element is inserted: the observer moves to
    /// it and its tiles near the viewport are fitted in the frame it first paints. When the
    /// element is removed (its reactive owner is cleaned up), the fitter unobserves it and drops
    /// its reference, so the old grid and its tiles can be collected.
    pub(in crate::tabs::mcbrowser) fn track_grid(grid: Element) {
        let Some(mount) = with_fitter(|fitter| {
            if let Some(old) = fitter.grid.take() {
                fitter.observer.unobserve(&old);
            }
            fitter.observer.observe(&grid);
            fitter.grid = Some(grid);
            fitter.grid_width = UNMEASURED;
            fitter.mount += 1;
            fitter.mount
        }) else {
            return;
        };
        leptos::prelude::on_cleanup(move || release_grid(mount));
        refresh();
    }

    fn release_grid(mount: u64) {
        with_fitter(|fitter| {
            if fitter.mount != mount {
                return;
            }
            if let Some(grid) = fitter.grid.take() {
                fitter.observer.unobserve(&grid);
            }
            fitter.grid_width = 0;
            fitter.done = js_sys::WeakSet::new();
        });
    }

    /// The grid's rows or the search highlighting changed, or a grid was created: refit the
    /// tiles near the viewport in the next frame, before it paints.
    pub(in crate::tabs::mcbrowser) fn refresh() {
        let request = with_fitter(|fitter| {
            fitter.done = js_sys::WeakSet::new();
            !std::mem::replace(&mut fitter.frame_requested, true)
        })
        .unwrap_or(false);
        if request {
            leptos::prelude::request_animation_frame(|| {
                with_fitter(|fitter| {
                    fitter.frame_requested = false;
                    // A new grid's width, so that the observer's first callback (after this
                    // frame's layout) sees no change and does not fit the same tiles again.
                    if fitter.grid_width == UNMEASURED {
                        fitter.grid_width = fitter.grid.as_ref().map_or(0, Element::client_width);
                    }
                });
                fit_near();
            });
        }
    }

    /// Fits the labels within a screen of the viewport that are not fitted for their current
    /// size yet. Tiles are laid out in rows in DOM order, so their tops never decrease along the
    /// collection: a binary search finds the first tile near the viewport, and the walk stops at
    /// the first one past it.
    fn fit_near() {
        let Some((stems, done)) = with_fitter(|fitter| {
            (
                fitter.stems.clone().unchecked_into::<LiveCollection>(),
                fitter.done.clone(),
            )
        }) else {
            return;
        };
        let count = stems.length();
        if count == 0 {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        // The layout viewport, or the visual one when a phone's browser bar has slid away.
        let Some(viewport) = window
            .document()
            .and_then(|document| document.document_element())
            .map(|root| {
                let inner = window
                    .inner_height()
                    .ok()
                    .and_then(|height| height.as_f64())
                    .unwrap_or(0.0);
                f64::from(root.client_height()).max(inner)
            })
        else {
            return;
        };
        let (near_top, near_bottom) = (-viewport, 2.0 * viewport);
        let rect = |index: u32| {
            stems
                .item(index)
                .map(|stem| stem.get_bounding_client_rect())
        };
        // A hidden grid (another tab, or display: none) has no boxes: nothing to fit.
        match rect(0) {
            Some(first) if first.width() > 0.0 || first.height() > 0.0 => {}
            _ => return,
        }
        // First index whose bottom reaches the near zone.
        let (mut lo, mut hi) = (0u32, count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if rect(mid).is_some_and(|r| r.bottom() < near_top) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut labels = Vec::new();
        for index in lo..count {
            let Some(stem) = stems.item(index) else {
                break;
            };
            if stem.get_bounding_client_rect().top() > near_bottom {
                break;
            }
            let Some(label) = stem.parent_element() else {
                continue;
            };
            if !done.has(label.unchecked_ref()) {
                labels.push(label);
            }
        }
        fit(&labels, &done);
    }

    /// The stem's text nodes and, for every character after the first, its end as (index into
    /// the nodes, UTF-16 offset): search highlighting splits the text into several nodes.
    fn text_stops(root: &Node, nodes: &mut Vec<Node>, stops: &mut Vec<(usize, u32)>) {
        let mut child = root.first_child();
        while let Some(node) = child {
            match node.node_type() {
                Node::TEXT_NODE => {
                    let text = node.node_value().unwrap_or_default();
                    let index = nodes.len();
                    let mut offset = 0u32;
                    for ch in text.chars() {
                        offset += ch.len_utf16() as u32;
                        stops.push((index, offset));
                    }
                    child = node.next_sibling();
                    nodes.push(node);
                    continue;
                }
                Node::ELEMENT_NODE => text_stops(&node, nodes, stops),
                _ => {}
            }
            child = node.next_sibling();
        }
    }

    /// The stem's font, which decides the width of its "…" (a style read, no layout).
    fn ellipsis_key(stem: &HtmlElement) -> String {
        let Some(style) =
            web_sys::window().and_then(|window| window.get_computed_style(stem).ok().flatten())
        else {
            return String::new();
        };
        ["font-style", "font-weight", "font-size", "font-family"]
            .iter()
            .map(|property| style.get_property_value(property).unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Width of the "…" the stem's `text-overflow` draws, in the stem's own font; cached per
    /// font (see `Fitter::ellipsis`).
    fn cached_ellipsis_width(document: &web_sys::Document, stem: &HtmlElement) -> f64 {
        let key = ellipsis_key(stem);
        if let Some(Some(width)) = with_fitter(|fitter| {
            fitter
                .ellipsis
                .as_ref()
                .filter(|(cached, _)| *cached == key)
                .map(|(_, width)| *width)
        }) {
            return width;
        }
        let width = ellipsis_width(document, stem);
        with_fitter(|fitter| fitter.ellipsis = Some((key, width)));
        width
    }

    /// Width of the "…" the stem's `text-overflow` draws, in the stem's own font.
    fn ellipsis_width(document: &web_sys::Document, stem: &HtmlElement) -> f64 {
        let Ok(probe) = document.create_element("span") else {
            return 0.0;
        };
        probe.set_text_content(Some("\u{2026}"));
        if stem.append_child(&probe).is_err() {
            return 0.0;
        }
        let width = probe.get_bounding_client_rect().width();
        probe.remove();
        width
    }

    fn fit(labels: &[Element], done: &js_sys::WeakSet) {
        if labels.is_empty() {
            return;
        }
        let Some(document) = web_sys::window().and_then(|window| window.document()) else {
            return;
        };
        let range = document.unchecked_ref::<RangeFactory>().create_range();
        let mut ellipsis = None::<f64>;
        let mut writes: Vec<(Element, HtmlElement, StemFit)> = Vec::new();
        let mut nodes: Vec<Node> = Vec::new();
        let mut stops: Vec<(usize, u32)> = Vec::new();
        let mut measured: Vec<f64> = Vec::new();
        for label in labels {
            if !label.is_connected() {
                continue;
            }
            let Some(stem) = label
                .query_selector(".af-mcb-tile-stem")
                .ok()
                .flatten()
                .and_then(|stem| stem.dyn_into::<HtmlElement>().ok())
            else {
                continue;
            };
            let fitted = !stem
                .style()
                .get_property_value("max-width")
                .unwrap_or_default()
                .is_empty()
                || label.has_attribute(END_CUT_ATTR);
            // Without an extension nothing follows the ellipsis: a plain end ellipsis.
            let Some(ext) = label.query_selector(".af-mcb-tile-ext").ok().flatten() else {
                done.add(label.unchecked_ref());
                if fitted {
                    writes.push((label.clone(), stem, StemFit::Whole));
                }
                continue;
            };
            let label_rect = label.get_bounding_client_rect();
            if label_rect.width() <= 0.0 {
                continue;
            }
            let ext_rect = ext.get_bounding_client_rect();
            // The stem only shrinks once the name fills the label; with room to spare after the
            // extension it is whole, and there is nothing to write unless a stale `max-width`
            // has to go.
            if !fitted && ext_rect.right() < label_rect.right() - 0.5 {
                done.add(label.unchecked_ref());
                continue;
            }
            let ellipsis = *ellipsis.get_or_insert_with(|| cached_ellipsis_width(&document, &stem));
            let stem_left = stem.get_bounding_client_rect().left();
            let title_width = label_rect.right() - stem_left;
            let available = title_width - ext_rect.width();
            nodes.clear();
            stops.clear();
            text_stops(stem.as_ref(), &mut nodes, &mut stops);
            if range.set_start(stem.as_ref(), 0).is_err() {
                continue;
            }
            // Measured widths by character count (NaN = not measured yet): the final `max-width`
            // reuses the search's last measurement.
            measured.clear();
            measured.resize(stops.len() + 1, f64::NAN);
            let measured = std::cell::RefCell::new(&mut measured);
            let width = |count: usize| -> f64 {
                let known = measured.borrow()[count];
                if !known.is_nan() {
                    return known;
                }
                let Some(&(index, offset)) = count.checked_sub(1).and_then(|i| stops.get(i)) else {
                    return 0.0;
                };
                let px = if range.set_end(&nodes[index], offset).is_ok() {
                    range.bounding_rect().right() - stem_left
                } else {
                    0.0
                };
                measured.borrow_mut()[count] = px;
                px
            };
            let fit = match fit_count(stops.len(), available, ellipsis, width) {
                // Cut, but the extension is too wide to keep: the whole name is cut at its end.
                Some(_) if !keeps_extension(ext_rect.width(), title_width) => StemFit::End,
                Some(count) => {
                    StemFit::Stem((width(count) + ellipsis + 0.5).min(available).max(0.0))
                }
                None => StemFit::Whole,
            };
            done.add(label.unchecked_ref());
            if fit != StemFit::Whole || fitted {
                writes.push((label.clone(), stem, fit));
            }
        }
        for (label, stem, fit) in writes {
            fit.write(&label, &stem);
        }
    }

    /// How a caption or header title is fitted: whole, with the stem cut to a `max-width` in
    /// front of the extension, or cut at its end as one line of text (`END_CUT_ATTR`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(in crate::tabs::mcbrowser) enum StemFit {
        Whole,
        Stem(f64),
        End,
    }

    impl StemFit {
        /// Applies the fit: the stem's `max-width` and the title's `END_CUT_ATTR`.
        pub(in crate::tabs::mcbrowser) fn write(self, title: &Element, stem: &HtmlElement) {
            let style = stem.style();
            let _ = match self {
                Self::Stem(px) => style.set_property("max-width", &format!("{px:.2}px")),
                Self::Whole | Self::End => style.remove_property("max-width").map(|_| ()),
            };
            let _ = if self == Self::End {
                title.set_attribute(END_CUT_ATTR, END_CUT_VALUE)
            } else {
                title.remove_attribute(END_CUT_ATTR)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        highlight_stem, split_display_name,
        stem_fit::{fit_count, keeps_extension},
        tile_date_in,
    };
    use crate::tabs::mcbrowser::fx_icons::split_extension;

    #[test]
    fn display_split_keeps_only_extensions_that_look_like_one() {
        // Ordinary names split as `split_extension` does.
        for (name, stem, ext) in [
            ("atlas-cluster-policy.toml", "atlas-cluster-policy", ".toml"),
            ("Amélie.tar.gz", "Amélie", ".tar.gz"),
            (
                "atlas-snapshot-20261125.tar.zst",
                "atlas-snapshot-20261125",
                ".tar.zst",
            ),
            ("日本語の議事録.md", "日本語の議事録", ".md"),
            (
                "Interstellar.Horizon.2025.2160p.HEVC.mkv",
                "Interstellar.Horizon.2025.2160p.HEVC",
                ".mkv",
            ),
            // Ten characters after the dot is still an extension.
            ("service.properties", "service", ".properties"),
            ("README", "README", ""),
            (".gitignore", ".gitignore", ""),
            ("trailing.", "trailing.", ""),
        ] {
            assert_eq!(split_display_name(name), (stem, ext), "{name}");
            assert_eq!(split_display_name(name), split_extension(name), "{name}");
        }
        // Text after the last dot with white space, or over 10 characters: no extension.
        for name in [
            "release-notes.v2.0.0-rc1+build.5c0ffee2026-12-03T10-11-00Z-linux-x86_64-musl-static-stripped-signed",
            "Meeting notes 12.3 with the whole team",
            "draft.final version",
            "tab.a\tb",
            "notes.abcdefghijk",
            "日本語.とても長い拡張子のような文字列です",
        ] {
            assert_eq!(split_display_name(name), (name, ""), "{name}");
        }
        assert_eq!(split_display_name("ws.a\u{3000}b"), ("ws.a\u{3000}b", ""));
        // Ten characters counted as characters, not bytes.
        assert_eq!(split_display_name("x.ääääääääää"), ("x", ".ääääääääää"));
        assert_eq!(split_display_name("x.äääääääääää"), ("x.äääääääääää", ""));
    }

    #[test]
    fn a_cut_name_keeps_its_extension_only_when_the_stem_keeps_a_third_of_the_title() {
        // Ordinary extensions at phone width: ".tar.gz" (42px) in a 113px caption, ".properties"
        // (77px) in a 169px header.
        assert!(keeps_extension(42.0, 113.0));
        assert!(keeps_extension(77.0, 169.0));
        // Exactly two-thirds still keeps it; just over does not.
        assert!(keeps_extension(120.0, 180.0));
        assert!(!keeps_extension(120.1, 180.0));
        assert!(!keeps_extension(130.0, 113.0));
        assert!(!keeps_extension(543.0, 169.0));
        assert!(!keeps_extension(0.0, 0.0));
    }

    #[test]
    fn stem_fit_keeps_the_characters_that_fit_before_the_ellipsis() {
        // 20 characters of 7px: 140px of text; the ellipsis is 9px.
        let width = |count: usize| count as f64 * 7.0;
        // Everything fits: no max-width (with sub-pixel slack).
        assert_eq!(fit_count(20, 140.0, 9.0, width), None);
        assert_eq!(fit_count(20, 139.995, 9.0, width), None);
        assert_eq!(fit_count(0, 0.0, 9.0, width), None);
        // 100px: 13 characters (91px) + ellipsis (9px) = 100px fit exactly; 14 would not.
        assert_eq!(fit_count(20, 100.0, 9.0, width), Some(13));
        assert_eq!(fit_count(20, 99.9, 9.0, width), Some(12));
        // Room for less than one character plus the ellipsis: only the ellipsis.
        assert_eq!(fit_count(20, 10.0, 9.0, width), Some(0));
        assert_eq!(fit_count(20, 0.0, 9.0, width), Some(0));
        // Uneven glyphs ("iiiWWW"): the cut lands after the last whole glyph that fits.
        let glyphs = [3.0, 3.0, 3.0, 12.0, 12.0, 12.0];
        let uneven = |count: usize| glyphs[..count].iter().sum::<f64>();
        assert_eq!(fit_count(6, 30.0, 8.0, uneven), Some(4));
        assert_eq!(fit_count(6, 20.0, 8.0, uneven), Some(3));
    }

    #[test]
    fn stem_fit_search_matches_a_full_scan_with_few_measurements() {
        // Mixed glyph widths, as in "atlas-cluster-policy-very-long-name-1234".
        let glyphs: Vec<f64> = (0..40)
            .map(|i| [7.2, 3.1, 8.4, 6.0, 11.5, 4.4][i % 6] + (i % 7) as f64 * 0.3)
            .collect();
        let prefix = |count: usize| glyphs[..count].iter().sum::<f64>();
        let calls = std::cell::Cell::new(0usize);
        let counted = |count: usize| {
            calls.set(calls.get() + 1);
            prefix(count)
        };
        let ellipsis = 8.7;
        let mut most = 0;
        for tenth in 0..=2600 {
            let available = tenth as f64 / 10.0;
            let expected = (prefix(40) > available + 0.01).then(|| {
                (0..40)
                    .rev()
                    .find(|&k| k == 0 || prefix(k) + ellipsis <= available)
                    .unwrap()
            });
            calls.set(0);
            assert_eq!(
                fit_count(40, available, ellipsis, counted),
                expected,
                "{available}px"
            );
            most = most.max(calls.get());
        }
        // Whole width, the estimate and a bracket around it; never one per character.
        assert!(most <= 12, "{most} measurements");
    }

    #[test]
    fn tile_dates_drop_the_time_and_pass_other_text_through() {
        assert_eq!(tile_date_in("en", "2025-07-31T18:38:21.316Z"), "2025-07-31");
        assert_eq!(tile_date_in("de", "2026-11-28 09:05:00"), "2026-11-28");
        assert_eq!(tile_date_in("en", "yesterday"), "yesterday");
        assert_eq!(tile_date_in("en", ""), "");
    }

    #[test]
    fn split_extension_handles_simple_compound_and_dotfiles() {
        assert_eq!(
            split_extension("atlas-cluster-policy.toml"),
            ("atlas-cluster-policy", ".toml")
        );
        assert_eq!(
            split_extension("atlas-snapshot-20261125.tar.zst"),
            ("atlas-snapshot-20261125", ".tar.zst")
        );
        assert_eq!(split_extension(".gitignore"), (".gitignore", ""));
        assert_eq!(split_extension("README"), ("README", ""));
    }

    #[test]
    fn highlight_stem_finds_case_insensitive_matches() {
        assert_eq!(
            highlight_stem("atlas-cluster-policy", "policy files"),
            vec![("atlas-cluster-".into(), false), ("policy".into(), true),]
        );
        assert_eq!(
            highlight_stem("Policy-Changelog", "policy"),
            vec![("Policy".into(), true), ("-Changelog".into(), false)]
        );
        assert_eq!(highlight_stem("readme", ""), vec![("readme".into(), false)]);
    }
}
