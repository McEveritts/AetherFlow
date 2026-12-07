use crate::{ui_t, ui_t_with, Icon, IconName};
use af_web_core::{
    markdown::highlighted_html,
    worker::{WorkerRequest, WorkerResponse, MAX_EDITOR_BYTES},
    worker_pool::WorkerPool,
};
use leptos::prelude::*;
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};

const ICON_REPLACE: &[&str] = &[
    "M14 4a2 2 0 0 1 2-2",
    "M16 10a2 2 0 0 1-2-2",
    "M20 2a2 2 0 0 1 2 2",
    "M22 8a2 2 0 0 1-2 2",
    "M3 7l3 3 3-3",
    "M6 10V5a3 3 0 0 1 3-3h1",
    "M4 14h4a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2z",
];
const ICON_WRENCH: &[&str] = &[
    "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z",
];
const ICON_UNDO: &[&str] = &["M3 7v6h6", "M21 17a9 9 0 0 0-9-9 9 9 0 0 0-6 2.3L3 13"];
const ICON_REDO: &[&str] = &["M21 7v6h-6", "M3 17a9 9 0 0 1 9-9 9 9 0 0 1 6 2.3l3 2.7"];
const ICON_MINUS: &[&str] = &["M5 12h14"];
const ICON_WRAP: &[&str] = &[
    "M3 6h18",
    "M3 12h15a3 3 0 1 1 0 6h-4",
    "M3 18h7",
    "m16 16-2 2 2 2",
];

fn editor_icon(paths: &'static [&'static str]) -> impl IntoView {
    view! {
        <svg
            class="af-icon"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.75"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            {paths.iter().map(|d| view! { <path d=*d /> }).collect_view()}
        </svg>
    }
}

fn language_display_label(code: &str) -> &'static str {
    EDITOR_LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, label)| *label)
        .unwrap_or("Plain text")
}

fn format_editor_bytes(bytes: usize) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{:.1} MiB", b / MIB)
    }
}

#[derive(Clone)]
enum EditorStatus {
    Message(String),
    Replaced(usize),
}

impl EditorStatus {
    fn text(&self) -> String {
        match self {
            Self::Message(key) => {
                if key.is_empty() {
                    String::new()
                } else {
                    ui_t(key)
                }
            }
            Self::Replaced(count) => {
                ui_t_with("Replaced {count} matches", &[("count", &count.to_string())])
            }
        }
    }
}

/// Maximum UTF-8 payload editable in plain-text mode (matches backend `MAX_EDITOR_CONTENT_BYTES`).
pub use af_web_core::worker::MAX_TEXT_EDITOR_BYTES;

pub const BUNDLED_EDITOR_THEMES: [&str; 17] = [
    "chrome",
    "github",
    "solarized_light",
    "monokai",
    "dracula",
    "twilight",
    "tomorrow_night",
    "solarized_dark",
    "textmate",
    "clouds",
    "dawn",
    "eclipse",
    "xcode",
    "nord_dark",
    "one_dark",
    "terminal",
    "github_dark",
];

pub const EDITOR_LANGUAGES: &[(&str, &str)] = &[
    ("text", "Plain text"),
    ("rust", "Rust"),
    ("go", "Go"),
    ("python", "Python"),
    ("typescript", "TypeScript"),
    ("tsx", "TSX"),
    ("javascript", "JavaScript"),
    ("jsx", "JSX"),
    ("json", "JSON"),
    ("json5", "JSON5"),
    ("toml", "TOML"),
    ("yaml", "YAML"),
    ("shell", "Shell"),
    ("batchfile", "Batch"),
    ("powershell", "PowerShell"),
    ("markdown", "Markdown"),
    ("html", "HTML"),
    ("xml", "XML"),
    ("svg", "SVG"),
    ("css", "CSS"),
    ("scss", "SCSS"),
    ("less", "Less"),
    ("sql", "SQL"),
    ("ini", "INI / Env"),
    ("properties", "Properties"),
    ("dockerfile", "Dockerfile"),
    ("makefile", "Makefile"),
    ("gitignore", "Gitignore"),
    ("diff", "Diff / Patch"),
    ("c_cpp", "C / C++"),
    ("java", "Java"),
    ("csharp", "C#"),
    ("php", "PHP"),
    ("ruby", "Ruby"),
    ("lua", "Lua"),
    ("perl", "Perl"),
    ("swift", "Swift"),
    ("kotlin", "Kotlin"),
    ("scala", "Scala"),
    ("graphql", "GraphQL"),
    ("prisma", "Prisma"),
    ("terraform", "Terraform"),
    ("nginx", "Nginx"),
    ("apache_conf", "Apache Conf"),
    ("latex", "LaTeX"),
];

pub fn editor_theme_class(theme: &str) -> &'static str {
    let normalized = theme.trim().to_ascii_lowercase();
    let key = normalized.strip_prefix("ace/theme/").unwrap_or(&normalized);
    match key {
        "chrome" => "af-editor-theme-chrome",
        "github" => "af-editor-theme-github",
        "solarized_light" => "af-editor-theme-solarized-light",
        "monokai" => "af-editor-theme-monokai",
        "dracula" => "af-editor-theme-dracula",
        "twilight" => "af-editor-theme-twilight",
        "tomorrow_night" => "af-editor-theme-tomorrow-night",
        "solarized_dark" => "af-editor-theme-solarized-dark",
        "textmate" => "af-editor-theme-textmate",
        "clouds" => "af-editor-theme-clouds",
        "dawn" => "af-editor-theme-dawn",
        "eclipse" => "af-editor-theme-eclipse",
        "xcode" => "af-editor-theme-xcode",
        "nord_dark" => "af-editor-theme-nord-dark",
        "one_dark" => "af-editor-theme-one-dark",
        "terminal" => "af-editor-theme-terminal",
        "github_dark" => "af-editor-theme-github-dark",
        _ => "",
    }
}

pub fn editor_theme_tone(theme: &str) -> &'static str {
    let normalized = theme.trim().to_ascii_lowercase();
    let key = normalized.strip_prefix("ace/theme/").unwrap_or(&normalized);
    match key {
        "chrome" | "github" | "solarized_light" | "textmate" | "clouds" | "dawn" | "eclipse"
        | "xcode" => "light",
        "monokai" | "dracula" | "twilight" | "tomorrow_night" | "solarized_dark" | "nord_dark"
        | "one_dark" | "terminal" | "github_dark" => "dark",
        _ => "",
    }
}

pub fn editor_theme_label(theme: &str) -> String {
    let normalized = theme.trim().to_ascii_lowercase();
    let key = normalized.strip_prefix("ace/theme/").unwrap_or(&normalized);
    let known = match key {
        "chrome" => Some("Chrome"),
        "github" => Some("GitHub Light"),
        "solarized_light" => Some("Solarized Light"),
        "monokai" => Some("Monokai"),
        "dracula" => Some("Dracula"),
        "twilight" => Some("Twilight"),
        "tomorrow_night" => Some("Tomorrow Night"),
        "solarized_dark" => Some("Solarized Dark"),
        "textmate" => Some("TextMate"),
        "clouds" => Some("Clouds"),
        "dawn" => Some("Dawn"),
        "eclipse" => Some("Eclipse"),
        "xcode" => Some("Xcode"),
        "nord_dark" => Some("Nord Dark"),
        "one_dark" => Some("One Dark"),
        "terminal" => Some("Terminal"),
        "github_dark" => Some("GitHub Dark"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_owned();
    }
    let fallback: Vec<String> = key
        .split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect();
    if fallback.is_empty() {
        theme.trim().to_owned()
    } else {
        fallback.join(" ")
    }
}

fn line_count(text: &str) -> usize {
    text.bytes().filter(|byte| *byte == b'\n').count() + 1
}

fn gutter_text(text: &str) -> String {
    (1..=line_count(text))
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn within_highlight_limit(text: &str) -> bool {
    text.len() <= MAX_EDITOR_BYTES
}
pub fn within_editor_limit(text: &str) -> bool {
    text.len() <= MAX_TEXT_EDITOR_BYTES
}
/// The size in bytes the editor's LF `text` is saved with: one more byte per line break
/// when the file's ending is CRLF.
pub fn saved_len(text: &str, crlf: bool) -> usize {
    if crlf {
        text.len() + text.bytes().filter(|byte| *byte == b'\n').count()
    } else {
        text.len()
    }
}
/// Whether the editor's LF `text` stays within the 10 MiB limit once saved.
fn fits_saved_limit(text: &str, crlf: bool) -> bool {
    // At most one line break per byte: half the limit always fits.
    text.len() <= MAX_TEXT_EDITOR_BYTES / 2 || saved_len(text, crlf) <= MAX_TEXT_EDITOR_BYTES
}
/// Whether an edit from `before` to `next` passes the 10 MiB guard. Only an edit whose result
/// is over the limit once saved **and** larger once saved than the text before it is refused,
/// so a file that opened over the limit (mixed line endings saved with CRLF) can still be
/// trimmed.
fn edit_fits_saved_limit(before: &str, next: &str, crlf: bool) -> bool {
    fits_saved_limit(next, crlf) || saved_len(next, crlf) <= saved_len(before, crlf)
}

/// What Replace all does with its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplaceAllOutcome {
    /// The result is refused by the 10 MiB guard: "Editor limit is 10 MiB".
    OverLimit,
    /// The result is the text already there: nothing is recorded.
    Unchanged,
    /// The result is applied: "Replaced N matches".
    Apply,
}

/// The one decision both Replace all paths (in place, and the worker for texts up to 256
/// KiB) make before they report: the guard first, then whether the text changed.
fn replace_all_outcome(before: &str, next: &str, crlf: bool) -> ReplaceAllOutcome {
    if !edit_fits_saved_limit(before, next, crlf) {
        ReplaceAllOutcome::OverLimit
    } else if before == next {
        ReplaceAllOutcome::Unchanged
    } else {
        ReplaceAllOutcome::Apply
    }
}
/// `text` with every `\r\n` and lone `\r` turned into `\n`: all text entering the editor is
/// LF, as the textarea itself reports it.
pub fn to_lf(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        text.into()
    }
}
/// A toolbar paste of `clipboard` over the UTF-8 byte range `start..end` of `text`: the new
/// text and the byte offset just after the pasted text. The clipboard text is made LF first
/// (a Windows clipboard holds `\r\n`). `None` when the range is not on character boundaries.
fn pasted_edit(text: &str, start: usize, end: usize, clipboard: &str) -> Option<(String, usize)> {
    if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return None;
    }
    let pasted = to_lf(clipboard);
    let mut next = String::with_capacity(text.len() - (end - start) + pasted.len());
    next.push_str(&text[..start]);
    next.push_str(&pasted);
    next.push_str(&text[end..]);
    Some((next, start + pasted.len()))
}
fn literal_find_ranges(code: &str, pattern: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    if pattern.is_empty() {
        return vec![];
    }
    if case_sensitive {
        return code
            .match_indices(pattern)
            .map(|(start, m)| (start, start + m.len()))
            .collect();
    }
    let needle: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return vec![];
    }
    let mut folded: Vec<(char, usize, usize)> = Vec::with_capacity(code.len());
    for (idx, ch) in code.char_indices() {
        let end = idx + ch.len_utf8();
        for lower in ch.to_lowercase() {
            folded.push((lower, idx, end));
        }
    }
    let mut ranges = Vec::new();
    let mut i = 0;
    while i + needle.len() <= folded.len() {
        if folded[i..i + needle.len()]
            .iter()
            .zip(&needle)
            .all(|((c, _, _), n)| c == n)
        {
            let start = folded[i].1;
            let end = folded[i + needle.len() - 1].2;
            ranges.push((start, end));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    ranges
}
fn plain_find_replace(
    code: &str,
    pattern: &str,
    replacement: Option<&str>,
    case_sensitive: bool,
) -> (Vec<(usize, usize)>, String, usize) {
    let ranges = literal_find_ranges(code, pattern, case_sensitive);
    let Some(repl) = replacement else {
        return (ranges, String::new(), 0);
    };
    if ranges.is_empty() {
        return (ranges, code.to_owned(), 0);
    }
    let mut out = String::with_capacity(code.len());
    let mut last = 0usize;
    let mut count = 0usize;
    for &(start, end) in &ranges {
        if start < last
            || end > code.len()
            || !code.is_char_boundary(start)
            || !code.is_char_boundary(end)
        {
            continue;
        }
        out.push_str(&code[last..start]);
        out.push_str(repl);
        last = end;
        count += 1;
    }
    out.push_str(&code[last..]);
    (ranges, out, count)
}
fn next_match_range(ranges: &[(usize, usize)], cursor_byte: usize) -> Option<(usize, usize)> {
    ranges
        .iter()
        .copied()
        .find(|&(start, _)| start >= cursor_byte)
        .or_else(|| ranges.first().copied())
}
fn byte_offset(text: &str, utf16: u32) -> usize {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += c.len_utf16() as u32;
    }
    text.len()
}
/// The measured text metrics of the code textarea, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TextMetrics {
    /// The computed line height (1.6 × the font size, about 22.4px at 14px), not a rounded guess.
    line_height: f64,
    pad_top: f64,
    pad_bottom: f64,
}

/// A computed `px` length ("22.4px" → 22.4).
fn css_px(value: &str) -> Option<f64> {
    value
        .trim()
        .strip_suffix("px")?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|px| px.is_finite())
}

fn textarea_metrics(editor: &web_sys::HtmlTextAreaElement) -> Option<TextMetrics> {
    let style = web_sys::window()?.get_computed_style(editor).ok()??;
    let px = |name: &str| {
        style
            .get_property_value(name)
            .ok()
            .and_then(|value| css_px(&value))
    };
    let line_height = px("line-height")
        .or_else(|| px("font-size").map(|size| size * 1.6))
        .filter(|height| *height > 0.0)?;
    Some(TextMetrics {
        line_height,
        pad_top: px("padding-top").unwrap_or(0.0),
        pad_bottom: px("padding-bottom").unwrap_or(0.0),
    })
}

/// `metrics` with the line pitch the browser really lays out, from the scroll height of
/// `lines` unwrapped lines. Chromium snaps a 22.4px line height to 22.390625px (1/64px
/// units), which is 19px off by line 2000; Firefox keeps 22.4px. The computed value stays
/// when the text is shorter than the view or the measurement is not plausible.
fn measured_line_pitch(metrics: TextMetrics, scroll_height: f64, lines: usize) -> TextMetrics {
    if lines == 0 {
        return metrics;
    }
    let pitch = (scroll_height - metrics.pad_top - metrics.pad_bottom) / lines as f64;
    if (pitch - metrics.line_height).abs() <= 0.05 {
        TextMetrics {
            line_height: pitch,
            ..metrics
        }
    } else {
        metrics
    }
}

/// The top of the caret's visual row (from the top of the content box) when lines wrap,
/// measured on a throwaway copy of the text before the caret laid out like the textarea
/// (`.af-editor-measure`). It is added and removed before the next paint.
fn wrapped_row_top(
    editor: &web_sys::HtmlTextAreaElement,
    before_caret: &str,
    metrics: TextMetrics,
) -> Option<f64> {
    let document = editor.owner_document()?;
    let layers = editor.parent_element()?;
    let mirror = document.create_element("pre").ok()?;
    mirror.set_class_name("af-editor-measure");
    let _ = mirror.set_attribute("aria-hidden", "true");
    mirror.set_text_content(Some(before_caret));
    let marker = document.create_element("span").ok()?;
    marker.set_text_content(Some("\u{200b}"));
    mirror.append_child(&marker).ok()?;
    layers.append_child(&mirror).ok()?;
    let origin = mirror.get_bounding_client_rect().top();
    let rect = marker.get_bounding_client_rect();
    let _ = layers.remove_child(&mirror);
    // The marker's box sits centred in its line box; step back to the row's top.
    let offset =
        rect.top() - origin - metrics.pad_top - (metrics.line_height - rect.height()) / 2.0;
    Some((offset / metrics.line_height).round().max(0.0) * metrics.line_height)
}

/// The `scrollTop` that shows the caret's row (`row_top` from the top of the content box)
/// whole, with `pad_top` above it and `pad_bottom` below it, or `None` when it already is.
/// The new view starts on a whole line when the caret row stays whole that way (`max` is
/// the largest `scrollTop`).
fn caret_scroll_target(
    current: f64,
    client: f64,
    max: f64,
    row_top: f64,
    metrics: TextMetrics,
) -> Option<i32> {
    let highest = row_top;
    let lowest = row_top + metrics.line_height + metrics.pad_top + metrics.pad_bottom - client;
    let target = if current > highest + 0.5 || lowest > highest {
        // Above the view (or the view is shorter than one padded line): row at the top.
        whole_line_scroll(
            highest.floor().max(0.0),
            false,
            client,
            max,
            row_top,
            metrics,
        )
    } else if current < lowest - 0.5 && lowest.ceil() >= max - 0.5 {
        // The row's padded bottom is at (or past) the end of the text: the end shows the
        // row with its whole `pad_bottom` under it, which a whole-line start above the end
        // would cut short (WO-r9: the end-of-file cases keep the bottom room). The plain
        // target stays and the browser stops at the maximum.
        lowest.ceil()
    } else if current < lowest - 0.5 {
        whole_line_scroll(lowest.ceil(), true, client, max, row_top, metrics)
    } else {
        return None;
    };
    ((target - current).abs() >= 1.0).then_some(target as i32)
}

/// A self-scroll `target` moved so the first visible line is not cut in half: line n's top
/// sits at `pad_top + (n − 1) × line_height`, and 0 shows line 1 with its padding. It rounds
/// away from the caret row first (`down`: the view moves down to the caret), so the row
/// keeps its padding, then the other way. `target` stays when neither keeps the caret row
/// wholly in view within `max`.
fn whole_line_scroll(
    target: f64,
    down: bool,
    client: f64,
    max: f64,
    row_top: f64,
    metrics: TextMetrics,
) -> f64 {
    let lines = (target - metrics.pad_top) / metrics.line_height;
    let above = metrics.pad_top + lines.floor() * metrics.line_height;
    let below = metrics.pad_top + lines.ceil() * metrics.line_height;
    let candidates = if down { [below, above] } else { [above, below] };
    candidates
        .into_iter()
        // Whole pixels at or above the line's top, so that line is not cut.
        .map(|top| (top + 1e-6).floor().max(0.0))
        .find(|&top| {
            top <= max.max(0.0) + 0.5 && caret_row_fully_visible(top, client, row_top, metrics)
        })
        .unwrap_or(target)
}

/// Whether the caret's row (`row_top` from the top of the content box) is wholly inside
/// the view. Layout changes keep the caret in view only when this was true before them.
fn caret_row_fully_visible(current: f64, client: f64, row_top: f64, metrics: TextMetrics) -> bool {
    let top = row_top + metrics.pad_top;
    client > 0.0 && top >= current - 0.5 && top + metrics.line_height <= current + client + 0.5
}

/// A textarea selection, in UTF-16 units of the editor's text. The text is always LF (the
/// file's own line ending is restored on save), so these are the textarea's own offsets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Selection {
    start: u32,
    end: u32,
    backward: bool,
}

impl Selection {
    fn caret(at: u32) -> Self {
        Self {
            start: at,
            end: at,
            backward: false,
        }
    }

    /// The same selection inside `text`: each end clamped to its length and snapped to the
    /// character boundary at or before it, never between the halves of a surrogate pair.
    fn clamped(self, text: &str) -> Self {
        Self {
            start: char_boundary_at_or_before(text, self.start),
            end: char_boundary_at_or_before(text, self.end),
            backward: self.backward,
        }
    }

    /// The same selection after `old` was replaced by `new` (Replace all, Reload): each end
    /// keeps its line and column, clamped to the end of that line or of the text.
    fn moved_by_line(self, old: &str, new: &str) -> Self {
        let moved = |at: u32| {
            let (line, column) = line_and_column(old, at);
            offset_at_line_and_column(new, line, column)
        };
        Self {
            start: moved(self.start),
            end: moved(self.end),
            backward: self.backward,
        }
    }

    fn read(editor: &web_sys::HtmlTextAreaElement) -> Option<Self> {
        let start = editor.selection_start().ok().flatten()?;
        let end = editor.selection_end().ok().flatten().unwrap_or(start);
        let backward = editor.selection_direction().ok().flatten().as_deref() == Some("backward");
        Some(Self {
            start,
            end,
            backward,
        })
    }

    fn apply(self, editor: &web_sys::HtmlTextAreaElement) {
        let direction = if self.backward { "backward" } else { "forward" };
        let _ = editor.set_selection_range_with_direction(self.start, self.end, direction);
    }
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// The 0-based line and the UTF-16 column of a UTF-16 offset.
fn line_and_column(text: &str, utf16: u32) -> (usize, u32) {
    let before = &text[..byte_offset(text, utf16)];
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    (
        before.bytes().filter(|byte| *byte == b'\n').count(),
        utf16_len(&before[line_start..]),
    )
}

/// The UTF-16 offset of a 0-based line and UTF-16 column, clamped to the end of that line,
/// or to the end of the text when it has fewer lines. A column inside a character (an emoji
/// now covers it) snaps to the character boundary before it, so the caret stays left of it.
fn offset_at_line_and_column(text: &str, line: usize, column: u32) -> u32 {
    let start = if line == 0 {
        Some(0)
    } else {
        text.match_indices('\n').nth(line - 1).map(|(at, _)| at + 1)
    };
    let Some(start) = start else {
        return utf16_len(text);
    };
    let line_text = text[start..].split('\n').next().unwrap_or_default();
    utf16_offset(text, start) + char_boundary_at_or_before(line_text, column)
}

/// The last character boundary of `text` at or before the UTF-16 offset `utf16` (the end of
/// `text` when it is shorter), so an offset never falls between a surrogate pair's halves.
fn char_boundary_at_or_before(text: &str, utf16: u32) -> u32 {
    let mut units = 0u32;
    for c in text.chars() {
        let next = units + c.len_utf16() as u32;
        if next > utf16 {
            return units;
        }
        units = next;
    }
    units
}

/// A UTF-8 byte offset in `text` as UTF-16 units.
fn utf16_offset(text: &str, byte: usize) -> u32 {
    text.get(..byte).map_or(0, utf16_len)
}

/// One undo or redo step: the text to put back and the selection to put back with it.
#[derive(Clone, Debug, PartialEq)]
struct HistoryEntry {
    text: String,
    /// The selection when `text` is put back: the one from just before the edit (undo) or
    /// just after it (redo). `None`: worked out from a diff of the two texts.
    selection: Option<Selection>,
    /// The selection in the text that replaced `text`; the opposite entry puts it back.
    replaced_selection: Option<Selection>,
}

fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    const CHUNK: usize = 256;
    let shared = a.len().min(b.len());
    let mut len = 0;
    while len + CHUNK <= shared && a[len..len + CHUNK] == b[len..len + CHUNK] {
        len += CHUNK;
    }
    while len < shared && a[len] == b[len] {
        len += 1;
    }
    len
}

fn common_suffix_len(a: &[u8], b: &[u8], limit: usize) -> usize {
    const CHUNK: usize = 256;
    let (a_len, b_len) = (a.len(), b.len());
    let mut len = 0;
    while len + CHUNK <= limit
        && a[a_len - len - CHUNK..a_len - len] == b[b_len - len - CHUNK..b_len - len]
    {
        len += CHUNK;
    }
    while len < limit && a[a_len - len - 1] == b[b_len - len - 1] {
        len += 1;
    }
    len
}

/// Where the caret goes when `restored` replaces `current` (undo or redo): the end of the
/// part of `restored` that differs from `current`, so it lands at the edit. A UTF-8 byte
/// offset on a character boundary of `restored`.
fn edit_caret(restored: &str, current: &str) -> usize {
    let (a, b) = (restored.as_bytes(), current.as_bytes());
    let mut prefix = common_prefix_len(a, b);
    while prefix > 0 && !(restored.is_char_boundary(prefix) && current.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let mut suffix = common_suffix_len(a, b, a.len().min(b.len()) - prefix);
    while suffix > 0
        && !(restored.is_char_boundary(a.len() - suffix)
            && current.is_char_boundary(b.len() - suffix))
    {
        suffix -= 1;
    }
    a.len() - suffix
}

/// Records `next` as an edit of `value`, with the selection from just before the edit
/// (`before`, put back by undo) and just after it (`after`, put back by redo). False when it
/// was not applied: refused by the 10 MiB guard (`edit_fits_saved_limit`; `crlf`: the file is
/// saved with CRLF), or no change.
fn record_edit(
    value: RwSignal<String>,
    undo: RwSignal<Vec<HistoryEntry>>,
    redo: RwSignal<Vec<HistoryEntry>>,
    next: String,
    selections: (Option<Selection>, Option<Selection>),
    crlf: bool,
) -> bool {
    let (before, after) = selections;
    let previous = value.get_untracked();
    if previous == next || !edit_fits_saved_limit(&previous, &next, crlf) {
        return false;
    }
    undo.update(|history| {
        history.push(HistoryEntry {
            text: previous,
            selection: before,
            replaced_selection: after,
        });
        if history.len() > 100 {
            history.remove(0);
        }
    });
    redo.set(vec![]);
    value.set(next);
    true
}

/// What the next caret-reveal frame has to do. Requests made in the same frame merge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RevealRequest {
    /// Re-read the caret from the textarea's selection (the value changed).
    sync: bool,
    /// A caret-navigation key went down: reveal if the selection is still collapsed.
    nav: bool,
    /// Bring the caret row into view.
    reveal: bool,
    /// Only work out whether the caret row is still wholly in view.
    recheck: bool,
}

/// What a measured caret row depends on. The row is measured again only when one changes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowKey {
    caret: u32,
    revision: u64,
    wrap: bool,
    width: i32,
    line_height: f64,
}

/// Keys that move the caret without editing: they bring a collapsed caret into view.
fn is_caret_navigation_key(key: &str) -> bool {
    matches!(
        key,
        "ArrowUp"
            | "ArrowDown"
            | "ArrowLeft"
            | "ArrowRight"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
    )
}

#[component]
pub fn McBrowserCodeEditor(
    value: RwSignal<String>,
    #[prop(into)] language: String,
    #[prop(optional, into)] theme: Signal<String>,
    #[prop(optional, into)] readonly: Signal<bool>,
    /// True while the file cannot be saved at all (read-only or locked). It hides the
    /// "Ctrl S to save" hint. Without it the hint follows `readonly`.
    #[prop(optional, into)]
    save_locked: Option<Signal<bool>>,
    #[prop(optional)] on_save: Option<Callback<String>>,
    #[prop(default = true)] show_save: bool,
    #[prop(optional, into)] toolbar_extra: Option<ViewFn>,
    #[prop(optional, into)] toolbar_meta: Option<ViewFn>,
    #[prop(optional, into)] banner: Option<ViewFn>,
    /// True when the file is saved with CRLF line endings (the editor text stays LF). The
    /// footer size and the 10 MiB limit then count the bytes that will be saved.
    #[prop(optional, into)]
    crlf: Option<Signal<bool>>,
    /// Changes when the text was replaced from outside the editor by new content (a reload
    /// from the server): undo and redo start empty again.
    #[prop(optional, into)]
    history_epoch: Option<Signal<u64>>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    let crlf_ending = crlf;
    let crlf = move || crlf_ending.is_some_and(|crlf| crlf.get_untracked());
    let crlf_now = move || crlf_ending.is_some_and(|crlf| crlf.get());
    // The 10 MiB guard for an edit from `before` to `next` (see `edit_fits_saved_limit`).
    let fits_limit = move |before: &str, next: &str| edit_fits_saved_limit(before, next, crlf());
    let pool = StoredValue::new_local(WorkerPool::shared());
    let active_language = RwSignal::new(language);
    let highlighted = RwSignal::new(String::new());
    let generation = RwSignal::new(0u64);
    let body_ref = NodeRef::<leptos::html::Div>::new();
    let textarea = NodeRef::<leptos::html::Textarea>::new();
    let overlay = NodeRef::<leptos::html::Pre>::new();
    let gutter = NodeRef::<leptos::html::Pre>::new();
    let sync_scroll = move || {
        if let Some(editor) = textarea.try_get_untracked().flatten() {
            let top = editor.scroll_top();
            let left = editor.scroll_left();
            if let Some(highlight) = overlay.try_get_untracked().flatten() {
                highlight.set_scroll_top(top);
                highlight.set_scroll_left(left);
            }
            if let Some(gutter) = gutter.try_get_untracked().flatten() {
                gutter.set_scroll_top(top);
            }
        }
    };
    let undo = RwSignal::new(Vec::<HistoryEntry>::new());
    let redo = RwSignal::new(Vec::<HistoryEntry>::new());
    // New text from outside (Reload): Ctrl+Z must not bring back the text from before it.
    if let Some(epoch) = history_epoch {
        Effect::new(move |previous: Option<u64>| {
            let current = epoch.get();
            if previous.is_some_and(|previous| previous != current) {
                undo.set(vec![]);
                redo.set(vec![]);
            }
            current
        });
    }
    #[cfg(target_arch = "wasm32")]
    let initial_font = af_web_core::api::storage_get("aetherflow-editor-font-size")
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(14)
        .clamp(12, 24);
    #[cfg(not(target_arch = "wasm32"))]
    let initial_font = 14u8;
    #[cfg(target_arch = "wasm32")]
    let initial_wrap =
        af_web_core::api::storage_get("aetherflow-editor-word-wrap").as_deref() == Some("true");
    #[cfg(not(target_arch = "wasm32"))]
    let initial_wrap = false;
    let font = RwSignal::new(initial_font);
    let wrap_lines = RwSignal::new(initial_wrap);
    let preview = RwSignal::new(false);
    let find_open = RwSignal::new(false);
    let tools_open = RwSignal::new(false);
    let find_input = NodeRef::<leptos::html::Input>::new();
    let find_button = NodeRef::<leptos::html::Button>::new();
    let tools_button = NodeRef::<leptos::html::Button>::new();
    let open_find = move || {
        tools_open.set(false);
        find_open.set(true);
        request_animation_frame(move || {
            if let Some(input) = find_input.try_get_untracked().flatten() {
                let _ = input.focus();
            }
        });
    };
    let find = RwSignal::new(String::new());
    let replacement = RwSignal::new(String::new());
    let regex = RwSignal::new(false);
    let case_sensitive = RwSignal::new(false);
    let status = RwSignal::new(EditorStatus::Message(String::new()));
    let cursor = RwSignal::new((1usize, 1usize));
    let plain_mode = Memo::new(move |_| value.with(|text| !within_highlight_limit(text)));
    // The caret (the moving end of the selection) as a UTF-16 offset. A freshly opened
    // file starts at line 1, whatever the browser did with the caret when it set the value.
    let caret = StoredValue::new(0u32);
    // The last selection read from the textarea, and the one from just before the edit in
    // progress (`beforeinput`): an undo entry puts it back.
    let last_selection = StoredValue::new(Selection::default());
    let before_input = StoredValue::new(None::<Selection>);
    // Whether the caret row was wholly in view at the last scroll, selection change or
    // reveal. A layout change (callout, strip, resize) keeps the caret in view only then,
    // so a reader who scrolled away is never pulled back by it.
    let caret_row_visible = StoredValue::new(true);
    // The view height `caret_row_visible` was last worked out for.
    let visible_client = StoredValue::new(0i32);
    // Bumped on every value change; with the caret and layout it keys the measured row.
    let text_revision = StoredValue::new(0u64);
    let row_cache = StoredValue::new(None::<(RowKey, f64)>);
    let pending = StoredValue::new(RevealRequest::default());
    let reveal_scheduled = StoredValue::new(false);
    // Reads the selection into the footer and `caret`: (collapsed, caret moved).
    let sync_caret = move || -> Option<(bool, bool)> {
        let editor = textarea.try_get_untracked().flatten()?;
        let selection = Selection::read(&editor).unwrap_or_default();
        last_selection.try_set_value(selection);
        let Selection {
            start,
            end,
            backward,
        } = selection;
        let position = value.try_with_untracked(|text| {
            let before = &text[..byte_offset(text, start)];
            let column = before
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .chars()
                .count()
                + 1;
            (line_count(before), column)
        })?;
        if cursor.try_get_untracked()? != position {
            cursor.set(position);
        }
        let moved_to = if backward { start } else { end };
        let moved = caret.try_get_value()? != moved_to;
        if moved {
            caret.set_value(moved_to);
        }
        Some((start == end, moved))
    };
    // The top of the caret's row from the top of the content box. Measured (a mirror
    // layout when lines wrap) only when the caret, the text or the layout changed.
    let caret_row_top = move |editor: &web_sys::HtmlTextAreaElement, metrics: TextMetrics| {
        let wrap = wrap_lines.try_get_untracked()?;
        let key = RowKey {
            caret: caret.try_get_value()?,
            revision: text_revision.try_get_value()?,
            wrap,
            width: if wrap { editor.client_width() } else { 0 },
            line_height: metrics.line_height,
        };
        if let Some((cached, top)) = row_cache.try_get_value()? {
            if cached == key {
                return Some(top);
            }
        }
        let top = value
            .try_with_untracked(|text| {
                let before = &text[..byte_offset(text, key.caret)];
                if !wrap {
                    Some((line_count(before) - 1) as f64 * metrics.line_height)
                } else if within_highlight_limit(before) {
                    wrapped_row_top(editor, before, metrics)
                } else {
                    None
                }
            })
            .flatten()?;
        row_cache.set_value(Some((key, top)));
        Some(top)
    };
    // Does what the merged requests ask, with at most one row measurement. The caret row
    // is kept fully visible with the same padding line 1 has at the top: the browser's own
    // caret follow stops at the padding edge (the last line loses its lower part).
    let run_reveal = move || {
        let Some(request) = pending.try_update_value(std::mem::take) else {
            return;
        };
        let Some(editor) = textarea.try_get_untracked().flatten() else {
            return;
        };
        let mut reveal = request.reveal;
        let mut recheck = request.recheck;
        if request.sync || request.nav {
            if let Some((collapsed, moved)) = sync_caret() {
                reveal |= request.nav && collapsed;
                // A value change can move the caret row without moving the caret offset.
                recheck |= moved || request.sync;
            }
        }
        if !reveal && !recheck {
            return;
        }
        let client_px = editor.client_height();
        // The view height changed since the caret row was last seen whole: a layout change
        // (callout, strip, resize), whatever event reports it first. Chromium can scroll the
        // shrunk textarea back to an offset from before an earlier clamp and fire `scroll`
        // before the ResizeObserver; that scroll is not the reader's, so the row stays in view.
        let seen_client = visible_client.try_get_value().unwrap_or(0);
        if !reveal
            && seen_client > 0
            && client_px != seen_client
            && caret_row_visible.try_get_value().unwrap_or(false)
        {
            reveal = true;
        }
        visible_client.set_value(client_px);
        let client = f64::from(client_px);
        let row = textarea_metrics(&editor)
            .filter(|_| client > 0.0)
            .map(|metrics| {
                if wrap_lines.try_get_untracked().unwrap_or(true) {
                    return metrics;
                }
                let lines = value
                    .try_with_untracked(|text| line_count(text))
                    .unwrap_or(0);
                measured_line_pitch(metrics, f64::from(editor.scroll_height()), lines)
            })
            .and_then(|metrics| caret_row_top(&editor, metrics).map(|top| (metrics, top)));
        let Some((metrics, row_top)) = row else {
            caret_row_visible.set_value(false);
            return;
        };
        let current = f64::from(editor.scroll_top());
        if reveal {
            let max = f64::from(editor.scroll_height() - editor.client_height());
            if let Some(top) = caret_scroll_target(current, client, max, row_top, metrics) {
                editor.set_scroll_top(top);
                sync_scroll();
            }
            caret_row_visible.set_value(true);
        } else {
            caret_row_visible.set_value(caret_row_fully_visible(current, client, row_top, metrics));
        }
    };
    // Merges a request into the next animation frame (one reveal per frame, not one per
    // event).
    let request_reveal = move |update: fn(&mut RevealRequest)| {
        if pending.try_update_value(update).is_none() {
            return;
        }
        if !reveal_scheduled.try_get_value().unwrap_or(true) {
            reveal_scheduled.set_value(true);
            request_animation_frame(move || {
                if reveal_scheduled.try_set_value(false).is_none() {
                    run_reveal();
                }
            });
        }
    };
    // The user worked at the caret (typing, keyboard edits, undo or redo).
    let reveal_soon = move || request_reveal(|request| request.reveal = true);
    // A layout change: keep the caret row in view only if it was before the change.
    let follow_layout = move || {
        if caret_row_visible.try_get_value().unwrap_or(false) {
            request_reveal(|request| request.reveal = true);
        } else {
            request_reveal(|request| request.recheck = true);
        }
    };
    let resize_handle = StoredValue::new_local(
        None::<(web_sys::ResizeObserver, Closure<dyn FnMut(js_sys::Array)>)>,
    );
    Effect::new(move |_| {
        if let Some(element) = body_ref.get() {
            if resize_handle.with_value(|h| h.is_some()) {
                return;
            }
            // A callout mounting or unmounting, a strip opening, the dialog resizing:
            // the caret row stays in view if it was in view. Runs before paint.
            let callback =
                Closure::<dyn FnMut(js_sys::Array)>::new(move |_entries: js_sys::Array| {
                    if caret_row_visible.try_get_value().unwrap_or(false) {
                        pending.try_update_value(|request| request.reveal = true);
                    } else {
                        pending.try_update_value(|request| request.recheck = true);
                    }
                    run_reveal();
                    sync_scroll();
                });
            if let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
                observer.observe(&element);
                resize_handle.set_value(Some((observer, callback)));
            }
        }
    });
    on_cleanup(move || {
        resize_handle.update_value(|handle| {
            if let Some((observer, _)) = handle.take() {
                observer.disconnect();
            }
        });
    });
    // Setting the value moves the browser's caret to the end; put it back on line 1.
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        if textarea.get().is_none() {
            return false;
        }
        request_animation_frame(move || {
            if let Some(editor) = textarea.try_get_untracked().flatten() {
                let _ = editor.set_selection_range(0, 0);
                editor.set_scroll_top(0);
                caret.set_value(0);
                caret_row_visible.set_value(true);
                sync_scroll();
            }
        });
        true
    });
    // The textarea shows `value`. Edits at the caret set the DOM value themselves; any other
    // change (Reload, Replace all, Discard) keeps the selection, clamped to the new text,
    // and the view: the browser would put the caret at the end of the file.
    Effect::new(move |_| {
        let Some(editor) = textarea.get() else {
            return;
        };
        let changed = value.with(|text| {
            let shown = editor.value();
            if shown == *text {
                return false;
            }
            let selection = Selection::read(&editor);
            let (top, left) = (editor.scroll_top(), editor.scroll_left());
            editor.set_value(text);
            if let Some(selection) = selection {
                selection.moved_by_line(&shown, text).apply(&editor);
            }
            editor.set_scroll_top(top);
            editor.set_scroll_left(left);
            // Firefox scrolls a selection set on a blurred textarea into view a frame
            // later; the view stays where the reader left it.
            let hold = move || {
                if let Some(editor) = textarea.try_get_untracked().flatten() {
                    if editor.scroll_top() != top || editor.scroll_left() != left {
                        editor.set_scroll_top(top);
                        editor.set_scroll_left(left);
                        sync_scroll();
                    }
                }
            };
            request_animation_frame(move || {
                hold();
                request_animation_frame(hold);
            });
            true
        });
        if changed {
            sync_scroll();
        }
    });
    // Any value change: re-read the caret, never reveal it. Edits at the caret (input,
    // undo, redo, toolbar paste or cut) request their own reveal; Reload and Replace all
    // leave the view where it is.
    Effect::new(move |_| {
        value.track();
        text_revision.update_value(|revision| *revision += 1);
        request_reveal(|request| request.sync = true);
    });
    Effect::new(move |_| {
        let text = value.get();
        let language = active_language.get();
        generation.update(|g| *g += 1);
        if !within_highlight_limit(&text) {
            highlighted.set(String::new());
            return;
        }
        let ticket = generation.get_untracked();
        let pool = pool.get_value();
        spawn_local(async move {
            let result = pool
                .execute(WorkerRequest::TokenizeCode {
                    code: text.clone(),
                    language,
                })
                .await;
            if generation.try_get_untracked() == Some(ticket) {
                match result {
                    WorkerResponse::Tokens { spans } => {
                        highlighted.set(highlighted_html(&text, &spans))
                    }
                    WorkerResponse::Error { message } => status.set(EditorStatus::Message(message)),
                    _ => {}
                }
            }
        });
    });
    Effect::new(move |_| {
        font.track();
        #[cfg(target_arch = "wasm32")]
        af_web_core::api::storage_set(
            "aetherflow-editor-font-size",
            &font.get_untracked().to_string(),
        );
    });
    Effect::new(move |_| {
        let wrap = wrap_lines.get();
        #[cfg(target_arch = "wasm32")]
        af_web_core::api::storage_set(
            "aetherflow-editor-word-wrap",
            if wrap { "true" } else { "false" },
        );
        #[cfg(not(target_arch = "wasm32"))]
        let _ = wrap;
    });
    // Highlighting and value updates only keep the layers in step; they never scroll.
    Effect::new(move |_| {
        highlighted.track();
        value.track();
        sync_scroll();
        request_animation_frame(sync_scroll);
    });
    // Layout changes that may not resize the code body (font, wrap, preview) and the strips.
    Effect::new(move |_| {
        font.track();
        wrap_lines.track();
        preview.track();
        find_open.track();
        tools_open.track();
        sync_scroll();
        follow_layout();
    });
    // Puts a history entry back with its stored selection (or, without one, a caret at
    // the end of the part that differs), then reveals the caret row.
    let apply_history = move |entry: HistoryEntry| {
        let HistoryEntry {
            text, selection, ..
        } = entry;
        let selection = selection
            .unwrap_or_else(|| {
                let at = value.with_untracked(|current| edit_caret(&text, current));
                Selection::caret(utf16_offset(&text, at))
            })
            .clamped(&text);
        if let Some(editor) = textarea.get_untracked() {
            // Set the DOM value first: the browser would put the caret at the end.
            editor.set_value(&text);
            selection.apply(&editor);
        }
        value.set(text);
        sync_caret();
        reveal_soon();
    };
    // Moves the top entry of `from` to the text, and the current text to `to`.
    let step_history = move |from: RwSignal<Vec<HistoryEntry>>, to: RwSignal<Vec<HistoryEntry>>| {
        if readonly.get_untracked() {
            return;
        }
        if let Some(entry) = from.try_update(Vec::pop).flatten() {
            let current = value.get_untracked();
            to.update(|stack| {
                stack.push(HistoryEntry {
                    text: current,
                    selection: entry.replaced_selection,
                    replaced_selection: entry.selection,
                })
            });
            apply_history(entry);
        }
    };
    let undo_action = move || step_history(undo, redo);
    let redo_action = move || step_history(redo, undo);
    // A toolbar paste or cut: the edit plus a caret placed on purpose (`at`, a byte offset
    // in `next`), then a reveal. `before` is the selection it replaced. False when nothing
    // changed.
    let place_edit = move |next: String, before: Option<Selection>, at: usize| {
        if value.with_untracked(|text| *text == next || !fits_limit(text, &next)) {
            return false;
        }
        let after = Selection::caret(utf16_offset(&next, at)).clamped(&next);
        if let Some(editor) = textarea.get_untracked() {
            editor.set_value(&next);
            after.apply(&editor);
        }
        record_edit(value, undo, redo, next, (before, Some(after)), crlf());
        sync_caret();
        reveal_soon();
        true
    };
    let clipboard = move |action: &str| {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Some(editor) = textarea.get() else {
            return;
        };
        let Some(clipboard) = js_sys::Reflect::get(&window.navigator(), &"clipboard".into())
            .ok()
            .and_then(|clipboard| clipboard.dyn_into::<web_sys::Clipboard>().ok())
        else {
            status.set(EditorStatus::Message("Clipboard unavailable".into()));
            return;
        };
        let text = value.get_untracked();
        let before = Selection::read(&editor);
        let start = byte_offset(&text, before.map_or(0, |selection| selection.start));
        let end = byte_offset(&text, before.map_or(0, |selection| selection.end));
        if action == "paste" {
            if readonly.get_untracked() {
                return;
            }
            spawn_local(async move {
                match JsFuture::from(clipboard.read_text()).await {
                    Ok(pasted) => {
                        if value.get_untracked() != text {
                            return;
                        }
                        let clip = pasted.as_string().unwrap_or_default();
                        // LF before the limit check, the insertion, the caret and the
                        // history entry.
                        if let Some((next, at)) = pasted_edit(&text, start, end, &clip) {
                            if fits_limit(&text, &next) {
                                // The caret goes after the pasted text.
                                place_edit(next, before, at);
                                status.set(EditorStatus::Message("Clipboard updated".into()));
                            } else {
                                status.set(EditorStatus::Message("Editor limit is 10 MiB".into()));
                            }
                        }
                    }
                    Err(_) => status.set(EditorStatus::Message("Clipboard read denied".into())),
                }
            });
        } else {
            let selected = if start == end {
                text.clone()
            } else {
                text[start..end].to_string()
            };
            let cut = action == "cut";
            spawn_local(async move {
                match JsFuture::from(clipboard.write_text(&selected)).await {
                    Ok(_) => {
                        status.set(EditorStatus::Message("Clipboard updated".into()));
                        if cut && !readonly.get_untracked() && value.get_untracked() == text {
                            let mut next = text;
                            if start == end {
                                next.clear();
                            } else {
                                next.replace_range(start..end, "");
                            }
                            // The caret goes where the cut text was.
                            let at = if next.is_empty() { 0 } else { start };
                            place_edit(next, before, at);
                        }
                    }
                    Err(_) => status.set(EditorStatus::Message("Clipboard unavailable".into())),
                }
            });
        }
    };
    let run_find = move |replace: bool| {
        if replace && readonly.get_untracked() {
            return;
        }
        let original = value.get_untracked();
        let pattern = find.get_untracked();
        let replacement = replace.then(|| replacement.get_untracked());
        let use_regex = regex.get_untracked();
        let match_case = case_sensitive.get_untracked();
        let selection = textarea.get().and_then(|editor| Selection::read(&editor));
        let cursor_byte = selection
            .map(|selection| byte_offset(&original, selection.end))
            .unwrap_or(0);
        // Replace all keeps the selection on its line and column (the value effect puts it
        // back on the textarea the same way, without scrolling). Both paths report through
        // here: the 10 MiB guard first, and "Replaced N" only when the text changed.
        let replace_edit = move |text: String, replacements: usize| {
            // A replacement only enters LF text (the find fields are single-line inputs).
            let text = if text.contains('\r') {
                to_lf(&text).into_owned()
            } else {
                text
            };
            let outcome =
                value.with_untracked(|original| replace_all_outcome(original, &text, crlf()));
            match outcome {
                ReplaceAllOutcome::OverLimit => {
                    status.set(EditorStatus::Message("Editor limit is 10 MiB".into()));
                }
                ReplaceAllOutcome::Unchanged => {
                    let key = if replacements == 0 {
                        "No matches"
                    } else {
                        "No changes"
                    };
                    status.set(EditorStatus::Message(key.into()));
                }
                ReplaceAllOutcome::Apply => {
                    let after = selection.map(|selection| {
                        value.with_untracked(|original| selection.moved_by_line(original, &text))
                    });
                    status.set(EditorStatus::Replaced(replacements));
                    record_edit(value, undo, redo, text, (selection, after), crlf());
                }
            }
        };
        if !within_highlight_limit(&original) {
            if use_regex {
                status.set(EditorStatus::Message(
                    "Regex search is limited to 256 KiB".into(),
                ));
                return;
            }
            let (ranges, text, replacements) =
                plain_find_replace(&original, &pattern, replacement.as_deref(), match_case);
            if replace {
                replace_edit(text, replacements);
            } else if let (Some((start, end)), Some(editor)) =
                (next_match_range(&ranges, cursor_byte), textarea.get())
            {
                status.set(EditorStatus::Message("Match selected".into()));
                let _ = editor.focus();
                let _ = editor.set_selection_range(
                    original[..start].encode_utf16().count() as u32,
                    original[..end].encode_utf16().count() as u32,
                );
                sync_caret();
                reveal_soon();
            } else {
                status.set(EditorStatus::Message("No matches".into()));
            }
            return;
        }
        let pool = pool.get_value();
        spawn_local(async move {
            match pool
                .execute(WorkerRequest::FindReplace {
                    code: original.clone(),
                    pattern,
                    replacement,
                    regex: use_regex,
                    case_sensitive: match_case,
                })
                .await
            {
                WorkerResponse::FindResult {
                    ranges,
                    text,
                    replacements,
                } => {
                    if value.get_untracked() != original {
                        return;
                    }
                    if replace {
                        replace_edit(text, replacements);
                    } else if let (Some((start, end)), Some(editor)) =
                        (next_match_range(&ranges, cursor_byte), textarea.get())
                    {
                        status.set(EditorStatus::Message("Match selected".into()));
                        let _ = editor.focus();
                        let _ = editor.set_selection_range(
                            original[..start].encode_utf16().count() as u32,
                            original[..end].encode_utf16().count() as u32,
                        );
                        sync_caret();
                        reveal_soon();
                    } else {
                        status.set(EditorStatus::Message("No matches".into()));
                    }
                }
                WorkerResponse::Error { message } => {
                    let key = if message.starts_with("regex parse error")
                        || message.contains("compiled regex exceeds")
                    {
                        "Invalid regular expression".to_string()
                    } else {
                        message
                    };
                    status.set(EditorStatus::Message(key));
                }
                _ => {}
            }
        });
    };
    view! {
        <div
            class=move || {
                let theme_cls = editor_theme_class(&theme.get());
                if theme_cls.is_empty() {
                    "af-editor min-w-0 max-w-full overflow-clip".to_string()
                } else {
                    format!("af-editor {theme_cls} min-w-0 max-w-full overflow-clip")
                }
            }
            data-editor-theme=move || theme.get()
            data-editor-tone=move || editor_theme_tone(&theme.get())
            data-editor-language=move || active_language.get()
            on:keydown=move |event| {
                if event.ctrl_key() || event.meta_key() {
                    match event.key().to_lowercase().as_str() {
                        "s" => {
                            event.prevent_default();
                            if !readonly.get_untracked() {
                                if let Some(save) = on_save {
                                    save.run(value.get_untracked());
                                }
                            }
                        }
                        "f" => {
                            event.prevent_default();
                            open_find();
                        }
                        "z" => {
                            event.prevent_default();
                            if event.shift_key() { redo_action(); } else { undo_action(); }
                        }
                        "y" => {
                            event.prevent_default();
                            redo_action();
                        }
                        _ => {}
                    }
                } else if event.key() == "Escape" && (find_open.get_untracked() || tools_open.get_untracked()) {
                    event.prevent_default();
                    event.stop_propagation();
                    if find_open.get_untracked() {
                        find_open.set(false);
                        if let Some(button) = find_button.get_untracked() { let _ = button.focus(); }
                    } else {
                        tools_open.set(false);
                        if let Some(button) = tools_button.get_untracked() { let _ = button.focus(); }
                    }
                }
            }
        >
            <div class="af-editor-toolbar">
                <div class="af-fx-ed-tools">
                    <button
                        type="button"
                        node_ref=find_button
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        aria-expanded=move || find_open.get().to_string()
                        on:click=move |_| if find_open.get_untracked() { find_open.set(false) } else { open_find() }
                    >
                        {editor_icon(ICON_REPLACE)}
                        {move || ui_t("Find / Replace")}
                    </button>
                    <button
                        type="button"
                        node_ref=tools_button
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        aria-expanded=move || tools_open.get().to_string()
                        on:click=move |_| {
                            find_open.set(false);
                            tools_open.update(|open| *open = !*open);
                        }
                    >
                        {editor_icon(ICON_WRENCH)}
                        {move || ui_t("McBrowser.editorTools")}
                    </button>
                    {toolbar_extra.map(|slot| slot.run())}
                    <span class="af-fx-spacer"></span>
                    {toolbar_meta.map(|slot| slot.run())}
                    <Show when=move || {
                        on_save.is_some()
                            && !save_locked.map_or_else(|| readonly.get(), |locked| locked.get())
                    }>
                        <span class="af-fx-ed-hint af-fx-hide-sm">
                            <kbd class="af-v2-kbd">"Ctrl"</kbd>
                            <kbd class="af-v2-kbd">"S"</kbd>
                            <span>{move || ui_t("to save")}</span>
                        </span>
                    </Show>
                    <Show when=move || show_save && on_save.is_some()>
                        <button
                            type="button"
                            class="af-btn-primary af-v2-btn-primary af-v2-btn-primary--sm"
                            disabled=move || readonly.get()
                            on:click=move |_| {
                                if let Some(save) = on_save {
                                    save.run(value.get_untracked());
                                }
                            }
                        >
                            {move || ui_t("Save")}
                        </button>
                    </Show>
                </div>
                <div class="af-editor-options" hidden=move || !tools_open.get()>
                    <div class="af-fx-ed-opts">
                        <span class="af-fx-ed-grp">
                            <button
                                type="button"
                                class="af-v2-icon-btn af-v2-icon-btn--sm"
                                aria-label=move || ui_t("Undo")
                                title=move || ui_t("Undo")
                                disabled=move || readonly.get() || undo.with(Vec::is_empty)
                                on:click=move |_| undo_action()
                            >
                                {editor_icon(ICON_UNDO)}
                            </button>
                            <button
                                type="button"
                                class="af-v2-icon-btn af-v2-icon-btn--sm"
                                aria-label=move || ui_t("Redo")
                                title=move || ui_t("Redo")
                                disabled=move || readonly.get() || redo.with(Vec::is_empty)
                                on:click=move |_| redo_action()
                            >
                                {editor_icon(ICON_REDO)}
                            </button>
                        </span>
                        <span class="af-fx-vsep" aria-hidden="true"></span>
                        <span class="af-fx-ed-grp">
                            <button
                                type="button"
                                class="af-v2-icon-btn af-v2-icon-btn--sm"
                                aria-label=move || ui_t("Decrease font size")
                                title=move || ui_t("Decrease font size")
                                disabled=move || font.get() <= 12
                                on:click=move |_| font.update(|font| *font = font.saturating_sub(1).max(12))
                            >
                                {editor_icon(ICON_MINUS)}
                            </button>
                            <span class="af-fx-ed-font-val af-fx-num">
                                {move || ui_t_with("Font {size}px", &[("size", &font.get().to_string())])}
                            </span>
                            <button
                                type="button"
                                class="af-v2-icon-btn af-v2-icon-btn--sm"
                                aria-label=move || ui_t("Increase font size")
                                title=move || ui_t("Increase font size")
                                disabled={move || font.get() >= 24}
                                on:click=move |_| font.update(|font| *font = (*font + 1).min(24))
                            >
                                <Icon name=IconName::Plus />
                            </button>
                        </span>
                        <span class="af-fx-vsep" aria-hidden="true"></span>
                        <span class="af-fx-ed-grp">
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                on:click=move |_| clipboard("copy")
                            >
                                {move || ui_t("Copy")}
                            </button>
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                disabled=move || readonly.get()
                                on:click=move |_| clipboard("cut")
                            >
                                {move || ui_t("Cut")}
                            </button>
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                disabled=move || readonly.get()
                                on:click=move |_| clipboard("paste")
                            >
                                {move || ui_t("Paste")}
                            </button>
                        </span>
                        <span class="af-fx-vsep" aria-hidden="true"></span>
                        <button
                            type="button"
                            class="af-btn af-v2-btn af-v2-btn--sm"
                            data-variant="ghost"
                            data-testid="editor-word-wrap"
                            aria-pressed=move || wrap_lines.get().to_string()
                            on:click=move |_| wrap_lines.update(|wrap| *wrap = !*wrap)
                        >
                            {editor_icon(ICON_WRAP)}
                            {move || ui_t("Word wrap")}
                        </button>
                        <button
                            type="button"
                            class="af-btn af-v2-btn af-v2-btn--sm"
                            data-variant="ghost"
                            aria-pressed=move || preview.get().to_string()
                            on:click=move |_| preview.update(|preview| *preview = !*preview)
                        >
                            {move || ui_t("Markdown preview")}
                        </button>
                        <label class="af-fx-ed-field">
                            <span class="af-fx-ed-lb">{move || ui_t("Language")}</span>
                            <span class="af-fx-select-wrap af-fx-ed-select-wrap">
                                <span class="af-fx-select-sizer af-fx-select-sizer--sm" aria-hidden="true">
                                    {move || {
                                        let cur = active_language.get();
                                        EDITOR_LANGUAGES
                                            .iter()
                                            .find(|(code, _)| *code == cur)
                                            .map(|(_, label)| (*label).to_owned())
                                            .unwrap_or(cur)
                                    }}
                                </span>
                                <select
                                    class="af-input af-fx-select af-fx-select--sm af-fx-ed-select"
                                    data-testid="editor-language-select"
                                    aria-label=move || ui_t("Syntax language")
                                    prop:value=move || active_language.get()
                                    on:change=move |event| active_language.set(event_target_value(&event))
                                >
                                    {EDITOR_LANGUAGES
                                        .iter()
                                        .map(|(code, label)| {
                                            let code_val = (*code).to_owned();
                                            let label_txt = (*label).to_owned();
                                            view! { <option value=code_val>{label_txt}</option> }
                                        })
                                        .collect_view()}
                                </select>
                            </span>
                        </label>
                        {children.map(|tools| tools())}
                        <Show when=move || plain_mode.get()>
                            <span class="af-v2-chip">{move || ui_t("Plain text · >256 KiB")}</span>
                        </Show>
                        <Show when=move || readonly.get()>
                            <span class="af-v2-chip" data-tone="warn">
                                {move || ui_t("ReadOnly · Locked")}
                            </span>
                        </Show>
                    </div>
                </div>
            </div>
            <Show when=move || find_open.get()>
                <div class="af-editor-find af-fx-ed-find">
                    <input
                        node_ref=find_input
                        class="af-input af-v2-input af-fx-ed-find-input"
                        placeholder=move || ui_t("Find")
                        aria-label=move || ui_t("Find")
                        prop:value=move || find.get()
                        on:input=move |event| find.set(event_target_value(&event))
                        on:keydown=move |event| {
                            if event.key() == "Enter" {
                                event.prevent_default();
                                run_find(false);
                            }
                        }
                    />
                    <input
                        class="af-input af-v2-input af-fx-ed-find-input"
                        placeholder=move || ui_t("Replace")
                        aria-label=move || ui_t("Replace")
                        prop:value=move || replacement.get()
                        on:input=move |event| replacement.set(event_target_value(&event))
                    />
                    <label class="af-fx-check af-fx-ed-find-ck">
                        <input
                            type="checkbox"
                            class="af-fx-cb"
                            prop:checked=move || regex.get()
                            on:change=move |event| regex.set(event_target_checked(&event))
                        />
                        {move || ui_t("Regular expression")}
                    </label>
                    <label class="af-fx-check af-fx-ed-find-ck">
                        <input
                            type="checkbox"
                            class="af-fx-cb"
                            prop:checked=move || case_sensitive.get()
                            on:change=move |event| case_sensitive.set(event_target_checked(&event))
                        />
                        {move || ui_t("Match case")}
                    </label>
                    <button
                        type="button"
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        on:click=move |_| run_find(false)
                    >
                        {move || ui_t("Find next")}
                    </button>
                    <button
                        type="button"
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        disabled=move || readonly.get()
                        on:click=move |_| run_find(true)
                    >
                        {move || ui_t("Replace all")}
                    </button>
                </div>
            </Show>
            {banner.map(|slot| slot.run())}
            <div
                node_ref=body_ref
                class=move || {
                    format!(
                        "af-editor-body flex min-w-0 max-w-full af-editor-fs-{}{}",
                        font.get(),
                        if wrap_lines.get() { " af-editor-wrap" } else { "" }
                    )
                }
            >
                <pre node_ref=gutter aria-hidden="true" class="af-editor-gutter">{move || value.with(|text| gutter_text(text))}</pre>
                <div class="af-editor-layers min-w-0 flex-1 relative">
                    <pre
                        node_ref=overlay
                        aria-hidden="true"
                        class="af-editor-highlight"
                        inner_html=move || {
                            if plain_mode.get() {
                                String::new()
                            } else {
                                format!("{}\n", highlighted.get())
                            }
                        }
                    ></pre>
                    <textarea
                        node_ref=textarea
                        aria-label=move || ui_t("Editor text")
                        class=move || {
                            if plain_mode.get() {
                                "af-editor-input af-editor-plain"
                            } else {
                                "af-editor-input"
                            }
                        }
                        spellcheck="false"
                        autocomplete="off"
                        autocapitalize="off"
                        wrap=move || if wrap_lines.get() { "soft" } else { "off" }
                        readonly=move || readonly.get()
                        // The selection just before an edit, for undo to put back.
                        on:beforeinput=move |_| {
                            if let Some(editor) = textarea.get_untracked() {
                                before_input.set_value(Selection::read(&editor));
                            }
                        }
                        on:input=move |event| {
                            let next = event_target_value(&event);
                            let before = before_input
                                .try_update_value(Option::take)
                                .flatten()
                                .or_else(|| last_selection.try_get_value());
                            if value.with_untracked(|text| fits_limit(text, &next)) {
                                // Typing and keyboard edits: the user works at the caret.
                                let after = textarea
                                    .get_untracked()
                                    .and_then(|editor| Selection::read(&editor));
                                record_edit(value, undo, redo, next, (before, after), crlf());
                                sync_caret();
                                reveal_soon();
                            } else {
                                status.set(EditorStatus::Message("Editor limit is 10 MiB".into()));
                                if let Some(editor) = textarea.get() {
                                    editor.set_value(&value.get_untracked());
                                    before
                                        .unwrap_or_else(|| Selection::caret(caret.get_value()))
                                        .apply(&editor);
                                }
                            }
                            sync_scroll();
                        }
                        on:keydown=move |event| {
                            if is_caret_navigation_key(&event.key()) {
                                request_reveal(|request| request.nav = true);
                            }
                        }
                        // Releasing a key, clicking or selecting only re-reads the caret: no
                        // reveal for Ctrl+A, mouse selection or a modifier key.
                        on:keyup=move |_| {
                            if let Some((_, true)) = sync_caret() {
                                request_reveal(|request| request.recheck = true);
                            }
                            sync_scroll();
                        }
                        on:click=move |_| {
                            if let Some((_, true)) = sync_caret() {
                                request_reveal(|request| request.recheck = true);
                            }
                            sync_scroll();
                        }
                        on:select=move |_| {
                            if let Some((_, true)) = sync_caret() {
                                request_reveal(|request| request.recheck = true);
                            }
                        }
                        on:scroll=move |_| {
                            sync_scroll();
                            request_reveal(|request| request.recheck = true);
                        }
                    ></textarea>
                </div>
                <Show when=move || preview.get()><crate::MarkdownView source=value/></Show>
            </div>
            <div class="af-fx-ed-foot af-fx-num">
                <span class="af-fx-ed-foot-left">
                    <span>
                        {move || {
                            let (line, col) = cursor.get();
                            ui_t_with(
                                "Line {line}, Col {col} · {count} lines",
                                &[
                                    ("line", &line.to_string()),
                                    ("col", &col.to_string()),
                                    ("count", &value.with(|text| line_count(text)).to_string()),
                                ],
                            )
                        }}
                    </span>
                    // The separator sits outside the live region, which stays rendered
                    // while empty so its first message is announced.
                    <Show when=move || !status.with(|status| status.text().is_empty())>
                        <span class="af-fx-ed-foot-sep" aria-hidden="true">"·"</span>
                    </Show>
                    <span role="status" class="af-fx-ed-foot-msg">
                        {move || status.get().text()}
                    </span>
                </span>
                <span class="af-fx-ed-foot-meta">
                    {move || {
                        format!(
                            "{} · {}",
                            language_display_label(&active_language.get()),
                            format_editor_bytes(value.with(|text| saved_len(text, crlf_now())))
                        )
                    }}
                </span>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_px_reads_computed_lengths() {
        assert_eq!(css_px("22.4px"), Some(22.4));
        assert_eq!(css_px(" 12px "), Some(12.0));
        assert_eq!(css_px("normal"), None);
        assert_eq!(css_px("1.6"), None);
    }

    #[test]
    fn caret_scroll_target_keeps_the_caret_row_whole_and_starts_on_a_whole_line() {
        let metrics = TextMetrics {
            line_height: 22.4,
            pad_top: 12.0,
            pad_bottom: 12.0,
        };
        // Line n's top sits at 12 + (n − 1) × 22.4 from the top of the scroll area.
        let line_top = |n: f64| 12.0 + (n - 1.0) * 22.4;
        // A line starts within the top pixel row of the view.
        let starts_whole = |top: i32| {
            let next = ((f64::from(top) - 12.0) / 22.4 - 1e-9).ceil();
            top == 0 || line_top(next + 1.0) - f64::from(top) < 1.0
        };
        // 622px view, caret on line 29 (row top 28 × 22.4): its bottom plus 12px padding
        // must fit, so scrollTop ≥ 627.2 + 22.4 + 24 − 622 = 51.6. Rounded on to line 3's
        // top (56.8 → 56), not left at 52 with line 2 cut in half.
        assert_eq!(
            caret_scroll_target(34.0, 622.0, 5000.0, 627.2, metrics),
            Some(56)
        );
        assert!(line_top(3.0) - 56.0 < 1.0 && starts_whole(56));
        // Already whole: no change, wherever the user scrolled.
        assert_eq!(
            caret_scroll_target(52.0, 622.0, 5000.0, 627.2, metrics),
            None
        );
        assert_eq!(
            caret_scroll_target(56.0, 622.0, 5000.0, 627.2, metrics),
            None
        );
        assert_eq!(caret_scroll_target(0.0, 622.0, 5000.0, 0.0, metrics), None);
        // A callout shrank the view to 522px: scroll on to the caret again, to line 8's top
        // (168.8), so no half line sits under the callout.
        assert_eq!(
            caret_scroll_target(52.0, 522.0, 5000.0, 627.2, metrics),
            Some(168)
        );
        assert!(starts_whole(168));
        // Caret above the view: its row near the top, with the line above it whole.
        assert_eq!(
            caret_scroll_target(300.0, 622.0, 5000.0, 44.8, metrics),
            Some(34)
        );
        assert!(starts_whole(34));
        assert_eq!(
            caret_scroll_target(34.0, 622.0, 5000.0, 0.0, metrics),
            Some(0)
        );
        // A view shorter than one padded line shows the whole row at the top.
        assert_eq!(
            caret_scroll_target(0.0, 30.0, 5000.0, 224.0, metrics),
            Some(236)
        );
        // The last line of a 600-line file: no whole-line position keeps it whole within
        // the maximum, so the plain target stays (the browser stops at the maximum).
        assert_eq!(
            caret_scroll_target(2016.0, 622.0, 12834.0, 599.0 * 22.4, metrics),
            Some(12842)
        );
        // Every self-scroll on the way down a long file starts on a whole line.
        for line in 30..560 {
            let row_top = f64::from(line - 1) * 22.4;
            if let Some(top) = caret_scroll_target(0.0, 622.0, 12834.0, row_top, metrics) {
                assert!(starts_whole(top), "line {line} → {top}");
                assert!(caret_row_fully_visible(
                    f64::from(top),
                    622.0,
                    row_top,
                    metrics
                ));
            }
        }
    }

    #[test]
    fn the_end_of_file_reveal_keeps_the_whole_bottom_padding() {
        // WO-r9: 16px of bottom room; Chromium's 22.390625px rows, 600 lines, 620px view:
        // scrollHeight 12 + 600 × 22.390625 + 16 = 13462.4 → maximum 12842.
        let metrics = TextMetrics {
            line_height: 22.390625,
            pad_top: 12.0,
            pad_bottom: 16.0,
        };
        let last_row = 599.0 * 22.390625;
        // The padded row needs 12842.37: the end, not the whole-line start at 12841 (which
        // kept the row whole but 1.4px short of its padding).
        assert_eq!(
            caret_scroll_target(2016.0, 620.0, 12842.0, last_row, metrics),
            Some(12843)
        );
        // Already at the end: nothing to do.
        assert_eq!(
            caret_scroll_target(12842.0, 620.0, 12842.0, last_row, metrics),
            None
        );
        // A line well above the end still starts the view on a whole line.
        let row_top = 400.0 * 22.390625;
        let top = caret_scroll_target(0.0, 620.0, 12842.0, row_top, metrics).unwrap();
        // A line starts within the top pixel row of the view.
        let next = ((f64::from(top) - 12.0) / 22.390625 - 1e-9).ceil();
        assert!(12.0 + next * 22.390625 - f64::from(top) < 1.0, "{top}");
        assert!(caret_row_fully_visible(
            f64::from(top),
            620.0,
            row_top,
            metrics
        ));
    }

    #[test]
    fn line_pitch_follows_the_browser_layout() {
        let metrics = TextMetrics {
            line_height: 22.4,
            pad_top: 12.0,
            pad_bottom: 12.0,
        };
        // Chromium, 2001 lines: scrollHeight 44828 → 22.390625px rows.
        let chromium = measured_line_pitch(metrics, 44828.0, 2001);
        assert!(
            (chromium.line_height - 22.3906).abs() < 0.001,
            "{chromium:?}"
        );
        assert_eq!((chromium.pad_top, chromium.pad_bottom), (12.0, 12.0));
        // Firefox, 2001 lines: 44846 → 22.4px.
        assert!((measured_line_pitch(metrics, 44846.0, 2001).line_height - 22.4).abs() < 0.001);
        // A short text fills the view (scrollHeight = clientHeight): keep the computed value.
        assert_eq!(measured_line_pitch(metrics, 624.0, 3), metrics);
        assert_eq!(measured_line_pitch(metrics, 624.0, 0), metrics);
    }

    #[test]
    fn caret_row_visibility_needs_the_whole_row_in_view() {
        let metrics = TextMetrics {
            line_height: 22.4,
            pad_top: 12.0,
            pad_bottom: 12.0,
        };
        // Line 1 at the top of a fresh file.
        assert!(caret_row_fully_visible(0.0, 622.0, 0.0, metrics));
        // Scrolled to the middle: line 1 is out of view.
        assert!(!caret_row_fully_visible(5000.0, 622.0, 0.0, metrics));
        // Line 100 (row top 2217.6, box 2229.6..2252) at scrollTop 2016 in a 622px view.
        assert!(caret_row_fully_visible(2016.0, 622.0, 2217.6, metrics));
        // The row's lower part is cut off by the bottom edge.
        assert!(!caret_row_fully_visible(1620.0, 622.0, 2217.6, metrics));
        // A collapsed view shows nothing.
        assert!(!caret_row_fully_visible(0.0, 0.0, 0.0, metrics));
    }

    #[test]
    fn history_entries_put_back_the_stored_selections() {
        let owner = Owner::new();
        owner.with(|| {
            // 99 text lines, then 500 blank lines (the S2 repro): Enter at the end of line
            // 100. A diff cannot tell which blank line was added; the stored selection can.
            let text = (1..=99)
                .map(|n| format!("a{n}"))
                .chain(std::iter::repeat_n(String::new(), 500))
                .collect::<Vec<_>>()
                .join("\n");
            let line_100_end = utf16_offset(&text, (1..=99).map(|n| format!("a{n}\n").len()).sum());
            let mut entered = text.clone();
            entered.insert(line_100_end as usize, '\n');
            let value = RwSignal::new(text.clone());
            let (undo, redo) = (RwSignal::new(vec![]), RwSignal::new(vec![]));
            let before = Selection::caret(line_100_end);
            let after = Selection::caret(line_100_end + 1);
            assert!(record_edit(
                value,
                undo,
                redo,
                entered.clone(),
                (Some(before), Some(after)),
                false
            ));
            let entry = undo.get_untracked().pop().unwrap();
            assert_eq!(entry.text, text);
            assert_eq!(entry.selection, Some(before), "undo goes back to line 100");
            assert_eq!(
                entry.replaced_selection,
                Some(after),
                "redo goes to line 101"
            );
            // The diff fallback lands at the end of the blank run instead.
            assert!(utf16_offset(&entered, edit_caret(&entered, &text)) > line_100_end + 400);
            // No change, or over the limit: nothing is recorded.
            assert!(!record_edit(
                value,
                undo,
                redo,
                entered,
                (None, None),
                false
            ));
            assert_eq!(undo.with_untracked(Vec::len), 1);
        });
    }

    #[test]
    fn selections_clamp_to_the_new_text() {
        let selection = Selection {
            start: 40,
            end: 90,
            backward: true,
        };
        assert_eq!(selection.clamped(&"x".repeat(200)), selection);
        assert_eq!(
            selection.clamped(&"x".repeat(50)),
            Selection {
                start: 40,
                end: 50,
                backward: true
            }
        );
        assert_eq!(
            selection.clamped(""),
            Selection {
                backward: true,
                ..Selection::default()
            }
        );
        // Replace all / Reload: each end keeps its line and column.
        let old = "key_1 = \"value 1\"\nkey_2 = \"value 2\"\nkey_3 = \"value 3\"";
        let new = "key_1 = \"v 1\"\nkey_2 = \"v 2\"\nkey_3 = \"v 3\"";
        let line_2_end = utf16_len("key_1 = \"value 1\"\nkey_2 = \"value 2\"");
        let moved = Selection::caret(line_2_end).moved_by_line(old, new);
        assert_eq!(
            moved,
            Selection::caret(utf16_len("key_1 = \"v 1\"\nkey_2 = \"v 2\""))
        );
        let col_3 = Selection {
            start: utf16_len("key_1 = \"value 1\"\nkey"),
            end: line_2_end,
            backward: true,
        };
        assert_eq!(
            col_3.moved_by_line(old, new),
            Selection {
                start: utf16_len("key_1 = \"v 1\"\nkey"),
                end: moved.end,
                backward: true
            }
        );
        // Fewer lines: the end of the text. Unicode columns count UTF-16 units.
        assert_eq!(
            Selection::caret(line_2_end).moved_by_line(old, "one"),
            Selection::caret(3)
        );
        assert_eq!(line_and_column("a\n😀é", 4), (1, 2));
        assert_eq!(line_and_column("a\n😀é", 5), (1, 3));
        assert_eq!(offset_at_line_and_column("a\n😀é\nb", 1, 9), 5);
        assert_eq!(offset_at_line_and_column("a\n😀é\nb", 2, 0), 6);
        // UTF-16 units: the emoji is two, "é" one.
        assert_eq!(utf16_len("a😀é"), 4);
        assert_eq!(utf16_offset("a😀é", "a😀".len()), 3);
        assert_eq!(utf16_offset("a😀é", 2), 0, "not a character boundary");
    }

    #[test]
    fn edit_caret_lands_at_the_edit_for_undo_and_redo() {
        // Undo typing "x" after "ab": the caret goes back to after "ab".
        assert_eq!(edit_caret("abc", "abxc"), 2);
        // Redo it: the caret goes after the "x".
        assert_eq!(edit_caret("abxc", "abc"), 3);
        // Undo a Backspace of "b": the caret is after the restored "b".
        assert_eq!(edit_caret("abc", "ac"), 2);
        // Undo a paste that replaced "zz" with "123".
        assert_eq!(edit_caret("azzb", "a123b"), 3);
        // Repeated characters never put the caret past the restored text.
        assert_eq!(edit_caret("aab", "ab"), 2);
        assert_eq!(edit_caret("ab", "aab"), 1);
        // Whole-text changes (Replace all, cut of everything).
        assert_eq!(edit_caret("hello", ""), 5);
        assert_eq!(edit_caret("", "hello"), 0);
        // Multi-byte characters: always a character boundary.
        let restored = "α😀é";
        for current in ["α😀è", "α😀", "😀é", "αé", "α😀éé"] {
            let at = edit_caret(restored, current);
            assert!(restored.is_char_boundary(at), "{current:?} → {at}");
        }
        assert_eq!(edit_caret("α😀é", "α😀è"), "α😀é".len());
        assert_eq!(edit_caret("α😀é", "αé"), "α😀".len());
    }

    #[test]
    fn edit_caret_finds_edits_past_the_compare_chunks() {
        // A 600-line file with an "x" typed on line 100 (the S1 repro), longer than the
        // 256-byte compare chunks on both sides of the edit.
        let lines: Vec<String> = (1..=600)
            .map(|n| format!("key_{n} = \"value {n}\""))
            .collect();
        let original = lines.join("\n");
        let line_100 = lines[..99].iter().map(|line| line.len() + 1).sum::<usize>();
        let mut typed = original.clone();
        typed.insert(line_100, 'x');
        assert_eq!(edit_caret(&original, &typed), line_100);
        assert_eq!(edit_caret(&typed, &original), line_100 + 1);
        assert_eq!(
            common_prefix_len(original.as_bytes(), typed.as_bytes()),
            line_100
        );
        let limit = original.len() - line_100;
        assert_eq!(
            common_suffix_len(original.as_bytes(), typed.as_bytes(), limit),
            original.len() - line_100
        );
    }

    #[test]
    fn only_caret_navigation_keys_request_a_reveal_on_keydown() {
        for key in [
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Home",
            "End",
            "PageUp",
            "PageDown",
        ] {
            assert!(is_caret_navigation_key(key), "{key}");
        }
        for key in ["a", "Control", "Shift", "z", "y", "Escape", "Tab", "Enter"] {
            assert!(!is_caret_navigation_key(key), "{key}");
        }
    }

    #[test]
    fn line_count_includes_empty_and_trailing_editor_lines() {
        for (text, count) in [
            ("", 1),
            ("hello", 1),
            ("\n", 2),
            ("one\ntwo\n", 3),
            ("α\r\n世界", 2),
        ] {
            assert_eq!(line_count(text), count, "{text:?}");
        }
    }

    #[test]
    fn gutter_numbers_match_the_editable_lines() {
        assert_eq!(gutter_text(""), "1");
        assert_eq!(gutter_text("one\ntwo\n"), "1\n2\n3");
        assert_eq!(
            gutter_text(&"\n".repeat(9)),
            "1\n2\n3\n4\n5\n6\n7\n8\n9\n10"
        );
    }

    #[test]
    fn browser_utf16_offsets_always_resolve_to_utf8_boundaries() {
        let text = "a😀é";
        for (units, bytes) in [(0, 0), (1, 1), (2, 5), (3, 5), (4, 7), (99, 7)] {
            assert_eq!(byte_offset(text, units), bytes);
            assert!(text.is_char_boundary(bytes));
        }
    }

    #[test]
    fn editor_limit_counts_bytes_and_accepts_the_exact_limit() {
        assert!(within_highlight_limit(&"x".repeat(MAX_EDITOR_BYTES)));
        assert!(!within_highlight_limit(&"x".repeat(MAX_EDITOR_BYTES + 1)));
        let mut utf8 = "é".repeat(MAX_EDITOR_BYTES / 2);
        assert!(within_highlight_limit(&utf8));
        utf8.push('é');
        assert!(utf8.chars().count() < MAX_EDITOR_BYTES);
        assert!(!within_highlight_limit(&utf8));
        assert!(within_editor_limit(&utf8));
        assert!(within_editor_limit(&"x".repeat(MAX_TEXT_EDITOR_BYTES)));
        assert!(!within_editor_limit(&"x".repeat(MAX_TEXT_EDITOR_BYTES + 1)));
    }

    #[test]
    fn plain_find_replace_handles_case_insensitive_unicode_and_replacements() {
        let source = "Alpha café ALPHA";
        let (ranges, _, _) = plain_find_replace(source, "alpha", None, false);
        assert_eq!(ranges.len(), 2);
        assert_eq!(&source[ranges[0].0..ranges[0].1], "Alpha");
        assert_eq!(&source[ranges[1].0..ranges[1].1], "ALPHA");

        let (_, replaced, count) = plain_find_replace(source, "alpha", Some("Beta"), false);
        assert_eq!(count, 2);
        assert_eq!(replaced, "Beta café Beta");

        let (sensitive, _, _) = plain_find_replace(source, "alpha", None, true);
        assert!(sensitive.is_empty());
    }

    #[test]
    fn editor_theme_class_maps_all_17_bundled_themes_to_finite_classes() {
        let mut light_count = 0usize;
        let mut dark_count = 0usize;
        for theme in BUNDLED_EDITOR_THEMES {
            let class = editor_theme_class(theme);
            assert!(
                class.starts_with("af-editor-theme-"),
                "expected finite theme class for {theme}, got {class:?}"
            );
            assert_eq!(editor_theme_class(&format!("ace/theme/{theme}")), class);
            let tone = editor_theme_tone(theme);
            assert!(
                matches!(tone, "light" | "dark"),
                "expected light or dark tone for {theme}, got {tone:?}"
            );
            assert_eq!(editor_theme_tone(&format!("ace/theme/{theme}")), tone);
            if tone == "light" {
                light_count += 1;
            } else {
                dark_count += 1;
            }
        }
        assert_eq!(light_count, 8);
        assert_eq!(dark_count, 9);
        assert_eq!(editor_theme_class("nord_dark"), "af-editor-theme-nord-dark");
        assert_eq!(
            editor_theme_class("github_dark"),
            "af-editor-theme-github-dark"
        );
        assert_eq!(editor_theme_class("textmate"), "af-editor-theme-textmate");
        assert_eq!(editor_theme_tone("chrome"), "light");
        assert_eq!(editor_theme_tone("dracula"), "dark");
        assert_eq!(editor_theme_tone("  ACE/THEME/SOLARIZED_LIGHT "), "light");
        assert_eq!(editor_theme_class("custom_unknown"), "");
        assert_eq!(editor_theme_tone("custom_unknown"), "");
        assert_eq!(editor_theme_tone(""), "");
    }

    #[test]
    fn editor_theme_labels_format_bundled_and_custom_names() {
        assert_eq!(editor_theme_label("dracula"), "Dracula");
        assert_eq!(editor_theme_label("github"), "GitHub Light");
        assert_eq!(editor_theme_label("github_dark"), "GitHub Dark");
        assert_eq!(editor_theme_label("solarized_light"), "Solarized Light");
        assert_eq!(editor_theme_label("ace/theme/nord_dark"), "Nord Dark");
        assert_eq!(editor_theme_label("custom_night"), "Custom Night");
        for theme in BUNDLED_EDITOR_THEMES {
            let label = editor_theme_label(theme);
            assert!(!label.is_empty(), "empty label for {theme}");
            assert!(!label.contains('_'), "raw underscore in label {label:?}");
        }
    }

    #[test]
    fn next_match_range_advances_past_cursor_and_wraps_at_eof() {
        let ranges = vec![(0, 5), (12, 17), (30, 35)];
        assert_eq!(next_match_range(&ranges, 0), Some((0, 5)));
        assert_eq!(next_match_range(&ranges, 5), Some((12, 17)));
        assert_eq!(next_match_range(&ranges, 17), Some((30, 35)));
        assert_eq!(next_match_range(&ranges, 35), Some((0, 5)));
        assert_eq!(next_match_range(&[], 0), None);
    }

    #[test]
    fn toolbar_paste_of_a_crlf_clipboard_enters_lf() {
        let owner = Owner::new();
        owner.with(|| {
            // The S1 repro: a Windows clipboard pasted at the start of line 2.
            let text = "alpha=1\nbravo=2\ncharlie=3\ndelta=4\n";
            let (next, at) = pasted_edit(text, 8, 8, "x=1\r\ny=2\r\nz=3\r\n").unwrap();
            assert_eq!(
                next,
                "alpha=1\nx=1\ny=2\nz=3\nbravo=2\ncharlie=3\ndelta=4\n"
            );
            assert!(!next.contains('\r'));
            // The caret goes right after the pasted text: 8 + "x=1\ny=2\nz=3\n".len().
            assert_eq!(at, 20);
            let caret = Selection::caret(utf16_offset(&next, at));
            assert_eq!(caret, Selection::caret(20));
            // The history entry holds the LF text and both selections.
            let value = RwSignal::new(text.to_owned());
            let (undo, redo) = (RwSignal::new(vec![]), RwSignal::new(vec![]));
            let before = Selection::caret(8);
            assert!(record_edit(
                value,
                undo,
                redo,
                next.clone(),
                (Some(before), Some(caret)),
                true
            ));
            assert_eq!(value.get_untracked(), next);
            assert_eq!(
                undo.get_untracked(),
                vec![HistoryEntry {
                    text: text.to_owned(),
                    selection: Some(before),
                    replaced_selection: Some(caret),
                }]
            );
            // A following toolbar Cut of "charlie=3" removes exactly that text: the
            // textarea's offsets and the value's offsets agree.
            let at = next.find("charlie=3").unwrap();
            let start = byte_offset(&next, utf16_offset(&next, at));
            let end = byte_offset(&next, utf16_offset(&next, at + 9));
            assert_eq!(&next[start..end], "charlie=3");
        });
    }

    #[test]
    fn toolbar_paste_of_lone_cr_clipboard_and_over_a_selection() {
        let owner = Owner::new();
        owner.with(|| {
            // Old Mac line breaks, pasted over the selected "bravo" after an emoji.
            let text = "😀 bravo\nend";
            let (start, end) = (text.find('b').unwrap(), text.find('\n').unwrap());
            let (next, at) = pasted_edit(text, start, end, "x=1\ry=2\r").unwrap();
            assert_eq!(next, "😀 x=1\ny=2\n\nend");
            assert_eq!(at, start + "x=1\ny=2\n".len());
            // UTF-16: the emoji is 2 units, then " " and the 8 pasted units.
            assert_eq!(utf16_offset(&next, at), 11);
            let value = RwSignal::new(text.to_owned());
            let (undo, redo) = (RwSignal::new(vec![]), RwSignal::new(vec![]));
            let selected = Selection {
                start: 3,
                end: 8,
                backward: false,
            };
            let caret = Selection::caret(11);
            assert!(record_edit(
                value,
                undo,
                redo,
                next.clone(),
                (Some(selected), Some(caret)),
                false
            ));
            let entry = undo.get_untracked().pop().unwrap();
            assert_eq!(
                (
                    entry.text.as_str(),
                    entry.selection,
                    entry.replaced_selection
                ),
                (text, Some(selected), Some(caret))
            );
            assert!(!value.get_untracked().contains('\r'));
            // A range off a character boundary is refused, not pasted into the emoji.
            assert_eq!(pasted_edit(text, 1, 1, "x"), None);
            assert_eq!(pasted_edit(text, 5, 4, "x"), None);
        });
    }

    #[test]
    fn line_endings_become_lf() {
        assert_eq!(to_lf("a\r\nb\rc\nd\r"), "a\nb\nc\nd\n");
        assert_eq!(to_lf("\r\r\n"), "\n\n");
        assert!(matches!(
            to_lf("plain\ntext"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn restored_carets_never_split_a_character() {
        // O1, Reload: caret after "abc" on line 1; the new line 1 has an emoji at columns
        // 2-3, so column 3 is inside it. The caret stays left of the emoji.
        let moved = Selection::caret(3).moved_by_line("abcdef\nline2\n", "ab😀cd\nline2\n");
        assert_eq!(moved, Selection::caret(2));
        // O1, Replace all: "a:)b" with the caret at column 2, ":)" replaced by the emoji.
        assert_eq!(
            Selection::caret(2).moved_by_line("a:)b\nline2\n", "a😀b\nline2\n"),
            Selection::caret(1)
        );
        // Column 3 in the new text is right after the emoji: a boundary, kept as is.
        assert_eq!(
            Selection::caret(3).moved_by_line("a:)b\n", "a😀b\n"),
            Selection::caret(3)
        );
        // A CJK Extension B character (U+20000, also two UTF-16 units) on line 2.
        let new = "x\n\u{20000}\u{20001}z";
        assert_eq!(offset_at_line_and_column(new, 1, 1), 2);
        assert_eq!(offset_at_line_and_column(new, 1, 2), 4);
        assert_eq!(offset_at_line_and_column(new, 1, 3), 4);
        assert_eq!(offset_at_line_and_column(new, 1, 4), 6);
        // Both ends of a selection snap, and keep their direction.
        let range = Selection {
            start: 2,
            end: 6,
            backward: true,
        };
        // Units in "a😀😀😀": a = 0..1, then emoji at 1..3, 3..5 and 5..7.
        assert_eq!(
            range.moved_by_line("abcdefgh", "a😀😀😀"),
            Selection {
                start: 1,
                end: 5,
                backward: true
            }
        );
    }

    #[test]
    fn clamped_selections_never_split_a_character() {
        let text = "a😀\u{20000}b";
        // UTF-16 units: a = 0..1, emoji = 1..3, U+20000 = 3..5, b = 5..6.
        assert_eq!(Selection::caret(2).clamped(text), Selection::caret(1));
        assert_eq!(Selection::caret(4).clamped(text), Selection::caret(3));
        assert_eq!(Selection::caret(3).clamped(text), Selection::caret(3));
        assert_eq!(Selection::caret(99).clamped(text), Selection::caret(6));
        let range = Selection {
            start: 2,
            end: 4,
            backward: false,
        };
        assert_eq!(
            range.clamped(text),
            Selection {
                start: 1,
                end: 3,
                backward: false
            }
        );
        assert_eq!(char_boundary_at_or_before("", 5), 0);
    }

    #[test]
    fn saved_size_counts_the_bytes_that_will_be_saved() {
        assert_eq!(saved_len("a\nb\n", false), 4);
        assert_eq!(saved_len("a\nb\n", true), 6);
        assert_eq!(saved_len("", true), 0);
        // Non-ASCII: "é" is 2 bytes, the emoji 4; one line break.
        assert_eq!(saved_len("é\n😀", false), 7);
        assert_eq!(saved_len("é\n😀", true), 8);
        // O3: 566 lines of 22 characters. LF 13,018 bytes; saved as CRLF 13,584 bytes.
        let text = format!("{}\n", "x".repeat(22)).repeat(566);
        assert_eq!(saved_len(&text, false), 13_018);
        assert_eq!(saved_len(&text, true), 13_584);
        assert_eq!(format_editor_bytes(saved_len(&text, true)), "13.3 KiB");
        assert_eq!(format_editor_bytes(saved_len(&text, false)), "12.7 KiB");
        // The 10 MiB guard counts the saved size too.
        let half = "\n".repeat(MAX_TEXT_EDITOR_BYTES / 2);
        assert!(fits_saved_limit(&half, true));
        let over = format!("{half}\n");
        assert!(fits_saved_limit(&over, false));
        assert!(!fits_saved_limit(&over, true));
        let full = "x".repeat(MAX_TEXT_EDITOR_BYTES - 1) + "\n";
        assert!(fits_saved_limit(&full, false));
        assert!(!fits_saved_limit(&full, true));
    }

    #[test]
    fn the_size_guard_allows_edits_that_do_not_grow_the_saved_size() {
        let owner = Owner::new();
        owner.with(|| {
            // S5: a CRLF file whose LF text is under 10 MiB but saves over it (it opened from
            // a mixed file whose raw bytes were under the limit). 4 saved bytes per line.
            let lines = MAX_TEXT_EDITOR_BYTES / 4 + 10;
            let start = "ab\n".repeat(lines);
            assert!(start.len() <= MAX_TEXT_EDITOR_BYTES);
            assert_eq!(saved_len(&start, true), MAX_TEXT_EDITOR_BYTES + 40);
            assert!(
                !fits_saved_limit(&start, true),
                "the text starts over the limit"
            );
            let value = RwSignal::new(start.clone());
            let (undo, redo) = (RwSignal::new(vec![]), RwSignal::new(vec![]));
            let edit = |next: String| record_edit(value, undo, redo, next, (None, None), true);

            // A deletion is allowed (still over the limit, but smaller).
            let deleted = start[1..].to_owned();
            assert!(edit_fits_saved_limit(&start, &deleted, true));
            assert!(edit(deleted.clone()), "deleting one character is allowed");
            assert_eq!(value.get_untracked(), deleted);
            // Deleting a whole line is allowed too.
            let trimmed = deleted["b\n".len()..].to_owned();
            assert!(edit(trimmed.clone()));
            // A same-size replacement does not grow the saved size: allowed.
            let swapped = format!("x{}", &trimmed[1..]);
            assert!(edit(swapped.clone()));
            // An insertion that grows the text is refused, and nothing is recorded.
            let grown = format!("y{swapped}");
            assert!(!edit_fits_saved_limit(&swapped, &grown, true));
            assert!(!edit(grown), "typing a character is refused");
            let entered = format!("{swapped}\n");
            assert!(!edit(entered), "Enter (2 saved bytes) is refused");
            assert_eq!(value.get_untracked(), swapped);
            assert_eq!(undo.with_untracked(Vec::len), 3);

            // Once trimmed under the limit, any edit that stays under it is allowed again.
            let under = "ab\n".repeat(MAX_TEXT_EDITOR_BYTES / 4 - 1);
            assert!(fits_saved_limit(&under, true));
            assert!(edit_fits_saved_limit(&under, &format!("{under}x"), true));
            // An LF text that starts over the limit follows the same rule.
            let lf_over = "x".repeat(MAX_TEXT_EDITOR_BYTES + 5);
            assert!(edit_fits_saved_limit(&lf_over, &lf_over[2..], false));
            assert!(!edit_fits_saved_limit(
                &lf_over,
                &format!("{lf_over}x"),
                false
            ));
            // Under the limit nothing changes: growing to exactly 10 MiB passes, one byte more
            // does not.
            let near = "x".repeat(MAX_TEXT_EDITOR_BYTES - 1);
            assert!(edit_fits_saved_limit(&near, &format!("{near}x"), false));
            assert!(!edit_fits_saved_limit(&near, &format!("{near}xy"), false));
        });
    }

    #[test]
    fn replace_all_checks_the_size_guard_before_it_reports() {
        // O2: a 256 KiB text where every character becomes 50 (a regex `.` on the worker
        // path) grows past 10 MiB: refused, so no "Replaced N".
        let original = "a".repeat(256 * 1024);
        let grown = "y".repeat(50).repeat(256 * 1024);
        assert!(saved_len(&grown, false) > MAX_TEXT_EDITOR_BYTES);
        assert_eq!(
            replace_all_outcome(&original, &grown, false),
            ReplaceAllOutcome::OverLimit
        );
        // CRLF counts the saved bytes: 2.6 M line breaks fit as LF but not as CRLF.
        let breaks = "\n".repeat(MAX_TEXT_EDITOR_BYTES / 4);
        let doubled = breaks.repeat(3);
        assert_eq!(
            replace_all_outcome(&breaks, &doubled, false),
            ReplaceAllOutcome::Apply
        );
        assert_eq!(
            replace_all_outcome(&breaks, &doubled, true),
            ReplaceAllOutcome::OverLimit
        );
        // No match, or a replacement equal to the match: the text is unchanged.
        assert_eq!(
            replace_all_outcome("alpha", "alpha", false),
            ReplaceAllOutcome::Unchanged
        );
        assert_eq!(
            replace_all_outcome("alpha", "omega", false),
            ReplaceAllOutcome::Apply
        );
        // A Replace all that shrinks a text that is over the limit is allowed, even when the
        // result is still over it.
        let over = "ab\n".repeat(MAX_TEXT_EDITOR_BYTES / 4 + 10);
        let shrunk = over.replacen('b', "", 5);
        assert!(!fits_saved_limit(&shrunk, true));
        assert_eq!(
            replace_all_outcome(&over, &shrunk, true),
            ReplaceAllOutcome::Apply
        );
    }
}
