use super::*;
use af_web_core::api::{api_url, api_url_for_server, RawResponse};
use af_web_core::models::api_files::{SortDirection, SortField, ViewMode};
use serde::de::DeserializeOwned;

pub(super) const BASE: &str = "/api/v1/auth/mcbrowser";
pub(super) const DIRECT_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024 * 1024;
pub(super) const CHUNK_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const MAX_CSV_PREVIEW_BYTES: u64 = 5 * 1024 * 1024;
pub(super) const MAX_EPUB_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MAX_CSV_PREVIEW_ROWS: usize = 500;
pub(super) const ARCHIVES: [(&str, &str); 9] = [
    ("zip", ".zip"),
    ("tar", ".tar"),
    ("targz", ".tar.gz"),
    ("tarbz2", ".tar.bz2"),
    ("tarxz", ".tar.xz"),
    ("tarlz4", ".tar.lz4"),
    ("tarsz", ".tar.sz"),
    ("tarbr", ".tar.br"),
    ("tarzst", ".tar.zst"),
];

pub(super) fn bytes(size: u64) -> String {
    let mut value = size as f64;
    let mut unit = "B";
    for candidate in ["KiB", "MiB", "GiB", "TiB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = candidate;
    }
    format!("{value:.1} {unit}")
}
pub(super) fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}
pub(super) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}
pub(super) fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
/// The path line under the file name in the editor and media preview headers: the path from
/// the workspace root with a leading `/`, for every file (`/name` in the root,
/// `/Folder/sub/name` in a sub-folder), as the path field above the list writes it.
pub(super) fn full_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}
pub(super) fn name_path(parent: &str, name: &str) -> Result<String, String> {
    if name.trim().is_empty() || name.contains('/') {
        return Err("Enter a single file or folder name.".into());
    }
    relative_path(&join(parent, name), false)
}
pub(super) fn error(message: impl Into<String>) -> ApiError {
    ApiError {
        status: 0,
        message: message.into(),
        code: None,
    }
}
pub(super) fn js_error(value: JsValue) -> ApiError {
    error(
        value
            .as_string()
            .unwrap_or_else(|| "Browser operation failed".into()),
    )
}
/// The JSON of a response, whatever it holds; an empty body reads as `null`.
fn parse_json(context: AppContext, status: u16, raw: &str) -> Result<Value, ApiError> {
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(raw).map_err(|_| {
        error(tt_with(
            context,
            "Invalid server response (HTTP {status})",
            &[("status", &(tt(context, &(status).to_string())).to_string())],
        ))
    })
}
/// The error in the body of a failed response.
fn response_error(status: u16, body: &Value) -> ApiError {
    ApiError {
        status,
        message: body["message"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("Request failed")
            .to_owned(),
        code: body["code"].as_str().map(str::to_owned),
    }
}
/// The body of a response read as `T`, and its ETag header.
pub(super) async fn response_body<T: DeserializeOwned>(
    context: AppContext,
    response: RawResponse,
) -> Result<(T, Option<String>), ApiError> {
    let response = checked(context, response).await?;
    let status = response.status();
    let etag = response.headers().get("ETag").ok().flatten();
    let body = parse_json(context, status, &response.text().await?)?;
    Ok((read_body(body)?, etag))
}
/// Passes a successful response on, and turns a failed one into its error.
pub(super) async fn checked(
    context: AppContext,
    response: RawResponse,
) -> Result<RawResponse, ApiError> {
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    let body = parse_json(context, status, &response.text().await?)?;
    Err(response_error(status, &body))
}
pub(super) fn header_u64(
    context: AppContext,
    response: &RawResponse,
    name: &str,
) -> Result<u64, ApiError> {
    response
        .headers()
        .get(name)
        .map_err(js_error)?
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| {
            error(tt_with(
                context,
                "Missing or invalid {name} response header",
                &[("name", (name))],
            ))
        })
}
pub(super) fn base64(data: &[u8]) -> String {
    pub(super) const TABLE: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let a = part[0] as usize;
        let b = part.get(1).copied().unwrap_or(0) as usize;
        let c = part.get(2).copied().unwrap_or(0) as usize;
        result.push(TABLE[a >> 2] as char);
        result.push(TABLE[((a & 3) << 4) | (b >> 4)] as char);
        result.push(if part.len() > 1 {
            TABLE[((b & 15) << 2) | (c >> 6)] as char
        } else {
            '='
        });
        result.push(if part.len() > 2 {
            TABLE[c & 63] as char
        } else {
            '='
        });
    }
    result
}
pub(super) fn metadata_value(response: &RawResponse, key: &str) -> Option<String> {
    let metadata = response.headers().get("Upload-Metadata").ok()??;
    let encoded = metadata.split(',').find_map(|entry| {
        let (name, value) = entry.trim().split_once(' ')?;
        (name == key).then_some(value)
    })?;
    let binary = web_sys::window()?.atob(encoded).ok()?;
    String::from_utf8(binary.chars().map(|c| c as u8).collect()).ok()
}
pub(super) async fn read_slice(
    file: &web_sys::File,
    from: u64,
    to: u64,
) -> Result<Vec<u8>, ApiError> {
    let blob = file
        .slice_with_f64_and_f64(from as f64, to as f64)
        .map_err(js_error)?;
    let buffer = JsFuture::from(blob.array_buffer())
        .await
        .map_err(js_error)?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}
pub(super) async fn hash(data: Vec<u8>) -> Result<String, ApiError> {
    match worker_pool()
        .execute(WorkerRequest::Sha256Chunk { bytes: data })
        .await
    {
        WorkerResponse::Hash { hex } => Ok(hex),
        WorkerResponse::Error { message } => Err(error(message)),
        _ => Err(error("The hashing worker returned an invalid response")),
    }
}
pub(super) async fn fingerprint(
    file: &web_sys::File,
    size: u64,
    conflict: &str,
) -> Result<String, ApiError> {
    let modified = file.last_modified() as u64;
    let first_end = size.min(64 * 1024);
    let last_start = first_end.max(size.saturating_sub(64 * 1024));
    // Discovery can reconcile publication before returning a session. Bind its
    // lookup identity to the requested policy so even that read cannot select
    // an older session authorized to overwrite under a different user intent.
    let mut data = format!("af-tus-fp-v2:{size}:{modified}:{conflict}:").into_bytes();
    data.extend(read_slice(file, 0, first_end).await?);
    data.push(b':');
    data.extend(read_slice(file, last_start, size).await?);
    Ok(format!(
        "v2:{size}:{modified}:{conflict}:{}",
        hash(data).await?
    ))
}
pub(super) fn upload_location_for_server(
    raw: &str,
    origin: &str,
    server: Option<&str>,
) -> Result<String, ApiError> {
    let base = url::Url::parse(origin).map_err(|_| error("Browser origin unavailable"))?;
    let url = base
        .join(raw.trim())
        .map_err(|_| error("Server returned an invalid upload session URL"))?;
    let expected_prefix = api_url_for_server(server, &format!("{BASE}/uploads/"));
    let path = url.path();
    let id = path.strip_prefix(&expected_prefix).unwrap_or_default();
    if url.origin() != base.origin()
        || url.query().is_some()
        || url.fragment().is_some()
        || id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(error("Server returned an invalid upload session URL"));
    }
    Ok(path.to_owned())
}

pub(super) fn upload_location(raw: &str, server: Option<&str>) -> Result<String, ApiError> {
    let origin = web_sys::window()
        .ok_or_else(|| error("Browser unavailable"))?
        .location()
        .origin()
        .map_err(js_error)?;
    upload_location_for_server(raw, &origin, server)
}

pub(super) const EDITOR_THEME_OPTIONS: [&str; 8] = [
    "chrome",
    "github",
    "solarized_light",
    "monokai",
    "dracula",
    "twilight",
    "tomorrow_night",
    "solarized_dark",
];

pub(super) const CSV_ENCODING_OPTIONS: [&str; 14] = [
    "utf-8",
    "windows-1252",
    "iso-8859-1",
    "iso-8859-2",
    "iso-8859-15",
    "windows-1250",
    "windows-1251",
    "utf-16le",
    "utf-16be",
    "shift_jis",
    "euc-jp",
    "gbk",
    "big5",
    "euc-kr",
];

pub(super) fn language(path: &str) -> &'static str {
    let file_name = leaf(path).to_ascii_lowercase();
    if file_name == "dockerfile" || file_name.starts_with("dockerfile.") {
        return "dockerfile";
    }
    if matches!(
        file_name.as_str(),
        "makefile" | "gnumakefile" | "ocamlmakefile"
    ) {
        return "makefile";
    }
    if file_name == ".gitignore" {
        return "gitignore";
    }
    if matches!(
        file_name.as_str(),
        ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".shrc"
    ) {
        return "shell";
    }
    if file_name == ".env" || file_name.starts_with(".env.") {
        return "ini";
    }
    if matches!(
        file_name.as_str(),
        "htaccess" | "htgroups" | "htpasswd" | ".htaccess" | ".htgroups" | ".htpasswd"
    ) {
        return "apache_conf";
    }
    match path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "go" => "go",
        "py" => "python",
        "ts" | "mts" | "cts" | "typescript" => "typescript",
        "tsx" => "tsx",
        "jsx" => "jsx",
        "js" | "jsm" | "mjs" | "cjs" => "javascript",
        "json5" => "json5",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "shell",
        "bat" | "cmd" => "batchfile",
        "ps1" => "powershell",
        "md" | "markdown" => "markdown",
        "html" | "htm" | "xhtml" => "html",
        "svg" => "svg",
        "xml" | "rdf" | "rss" | "wsdl" | "xslt" | "atom" | "mathml" | "mml" | "xul" | "xbl"
        | "xaml" => "xml",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "sql" => "sql",
        "properties" => "properties",
        "nginx" => "nginx",
        "ini" | "conf" | "cfg" | "prefs" | "env" => "ini",
        "cpp" | "c" | "cc" | "cxx" | "h" | "hh" | "hpp" | "ino" => "c_cpp",
        "java" => "java",
        "cs" => "csharp",
        "php" => "php",
        "rb" | "ru" | "gemspec" | "rake" => "ruby",
        "diff" | "patch" => "diff",
        "lua" => "lua",
        "pl" | "pm" => "perl",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "scala" | "sbt" => "scala",
        "gql" | "graphql" => "graphql",
        "prisma" => "prisma",
        "tf" | "tfvars" | "terragrunt" | "hcl" => "terraform",
        "tex" | "latex" | "ltx" | "bib" => "latex",
        _ => "text",
    }
}
pub(super) fn media_kind(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" | "tif" | "tiff" => {
            "image"
        }
        "mp4" | "webm" | "ogv" | "mov" | "mkv" | "m4v" => "video",
        "mp3" | "wav" | "ogg" | "oga" | "m4a" | "aac" | "flac" | "opus" => "audio",
        "pdf" => "pdf",
        "csv" | "tsv" => "csv",
        "epub" => "epub",
        _ => "",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CsvPreviewData {
    pub(super) delimiter: char,
    pub(super) headers: Vec<String>,
    pub(super) rows: Vec<Vec<String>>,
    pub(super) total_rows: usize,
    pub(super) truncated: bool,
}

pub(super) fn detect_csv_delimiter(raw: &str, path: &str) -> char {
    if path
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"))
    {
        return '\t';
    }
    let first_line = raw
        .trim_start_matches('\u{feff}')
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let candidates = [',', ';', '\t', '|'];
    let mut best = ',';
    let mut best_count = 0usize;
    for candidate in candidates {
        let mut count = 0usize;
        let mut in_quotes = false;
        for ch in first_line.chars() {
            if ch == '"' {
                in_quotes = !in_quotes;
            } else if !in_quotes && ch == candidate {
                count += 1;
            }
        }
        if count > best_count {
            best = candidate;
            best_count = count;
        }
    }
    best
}

pub(super) fn parse_csv_preview(raw: &str, delimiter: char, max_rows: usize) -> CsvPreviewData {
    let input = raw.trim_start_matches('\u{feff}');
    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut total_rows = 0usize;
    let mut truncated = false;

    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    let flush_row = |current: &mut Vec<String>,
                     headers: &mut Vec<String>,
                     rows: &mut Vec<Vec<String>>,
                     total_rows: &mut usize,
                     truncated: &mut bool| {
        if current.is_empty() || (current.len() == 1 && current[0].is_empty()) {
            current.clear();
            return;
        }
        let finished = std::mem::take(current);
        if headers.is_empty() {
            *headers = finished;
        } else {
            *total_rows += 1;
            if rows.len() < max_rows {
                rows.push(finished);
            } else {
                *truncated = true;
            }
        }
    };

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            in_quotes = true;
        } else if ch == delimiter {
            row.push(std::mem::take(&mut field));
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            flush_row(
                &mut row,
                &mut headers,
                &mut rows,
                &mut total_rows,
                &mut truncated,
            );
        } else {
            field.push(ch);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        flush_row(
            &mut row,
            &mut headers,
            &mut rows,
            &mut total_rows,
            &mut truncated,
        );
    }

    CsvPreviewData {
        delimiter,
        headers,
        rows,
        total_rows,
        truncated,
    }
}

pub(super) fn mcbrowser_media_url_encoded(encoded_path: &str) -> String {
    api_url(&format!("{BASE}/media?path={encoded_path}"))
}

pub(super) fn mcbrowser_preview_big_url_encoded(encoded_path: &str) -> String {
    api_url(&format!("{BASE}/preview/big?path={encoded_path}"))
}

pub(super) fn mcbrowser_preview_thumb_url_encoded(encoded_path: &str) -> String {
    api_url(&format!("{BASE}/preview/thumb?path={encoded_path}"))
}

pub(super) fn mcbrowser_download_url_encoded(encoded_path: &str) -> String {
    api_url(&format!("{BASE}/download?path={encoded_path}"))
}

pub(super) fn mcbrowser_preview_download_href(
    server: Option<&str>,
    encoded_path: &str,
) -> Option<String> {
    (!encoded_path.is_empty())
        .then(|| api_url_for_server(server, &format!("{BASE}/download?path={encoded_path}")))
}

pub(super) fn safe_subtitle_url_for_server(raw: &str, server: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("/api/v1/auth/mcbrowser/subtitle?") {
        return None;
    }
    if trimmed.contains('\r') || trimmed.contains('\n') || trimmed.contains("..") {
        return None;
    }
    Some(api_url_for_server(server, trimmed))
}

#[cfg(test)]
pub(super) fn safe_subtitle_url(raw: &str) -> Option<String> {
    safe_subtitle_url_for_server(raw, af_web_core::api::active_server().as_deref())
}

fn decode_windows_1252(bytes: &[u8]) -> String {
    const CP1252_HIGH: [char; 32] = [
        '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}',
        '\u{017D}', '\u{FFFD}', '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    ];
    bytes
        .iter()
        .map(|&b| {
            if (0x80..=0x9F).contains(&b) {
                CP1252_HIGH[(b - 0x80) as usize]
            } else {
                b as char
            }
        })
        .collect()
}

fn decode_iso_8859_15(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| match b {
            0xA4 => '\u{20AC}',
            0xA6 => '\u{0160}',
            0xA8 => '\u{0161}',
            0xB4 => '\u{017D}',
            0xB8 => '\u{017E}',
            0xBC => '\u{0152}',
            0xBD => '\u{0153}',
            0xBE => '\u{0178}',
            other => other as char,
        })
        .collect()
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let bom = if little_endian {
        &[0xff, 0xfe]
    } else {
        &[0xfe, 0xff]
    };
    let slice = bytes.strip_prefix(bom).unwrap_or(bytes);
    let (pairs, _) = slice.as_chunks::<2>();
    let units: Vec<u16> = pairs
        .iter()
        .map(|&pair| {
            if little_endian {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

#[cfg(target_arch = "wasm32")]
fn browser_text_decode(bytes: &[u8], encoding: &str) -> Option<String> {
    use wasm_bindgen::JsCast;
    let global = js_sys::global();
    let ctor = js_sys::Reflect::get(&global, &JsValue::from_str("TextDecoder"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    let ctor_args = js_sys::Array::of1(&JsValue::from_str(encoding));
    let decoder = js_sys::Reflect::construct(&ctor, &ctor_args).ok()?;
    let decode_fn = js_sys::Reflect::get(&decoder, &JsValue::from_str("decode"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    let view = js_sys::Uint8Array::from(bytes);
    let decode_args = js_sys::Array::of1(view.as_ref());
    js_sys::Reflect::apply(&decode_fn, &decoder, &decode_args)
        .ok()?
        .as_string()
}

fn decode_csv_bytes_native(bytes: &[u8], encoding: &str) -> Result<String, &'static str> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "" | "utf-8" | "utf8" => Ok(String::from_utf8_lossy(bytes).into_owned()),
        "windows-1252" | "cp1252" => Ok(decode_windows_1252(bytes)),
        "iso-8859-1" | "latin1" => Ok(bytes.iter().map(|&b| b as char).collect()),
        "iso-8859-15" | "latin9" => Ok(decode_iso_8859_15(bytes)),
        "utf-16le" => Ok(decode_utf16(bytes, true)),
        "utf-16be" => Ok(decode_utf16(bytes, false)),
        _ => Err("Unsupported CSV encoding"),
    }
}

pub(super) fn decode_csv_bytes(bytes: &[u8], encoding: &str) -> Result<String, &'static str> {
    let normalized = encoding.trim().to_ascii_lowercase();
    let target = if normalized.is_empty() {
        "utf-8"
    } else {
        normalized.as_str()
    };
    #[cfg(target_arch = "wasm32")]
    if let Some(decoded) = browser_text_decode(bytes, target) {
        return Ok(decoded);
    }
    decode_csv_bytes_native(bytes, target)
}

pub(super) fn is_valid_editor_theme(theme: &str) -> bool {
    !theme.is_empty()
        && theme.len() <= 64
        && theme.trim() == theme
        && theme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HydratedPreferences {
    pub(super) grid: bool,
    pub(super) sort: String,
    pub(super) descending: bool,
    pub(super) editor_theme: String,
}

pub(super) fn normalize_editor_theme(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("ace/theme/")
        .or_else(|| trimmed.strip_prefix("ACE/THEME/"))
        .unwrap_or(trimmed);
    is_valid_editor_theme(stripped).then(|| stripped.to_owned())
}

/// What the page shows for stored preferences. A view or order this version does not know
/// is shown as the list sorted by name.
pub(super) fn apply_preferences_from_server(saved: &PreferencesDocument) -> HydratedPreferences {
    HydratedPreferences {
        grid: matches!(saved.view, ViewMode::Grid | ViewMode::Gallery),
        sort: match saved.sort {
            SortField::Size => "size",
            SortField::Modified => "modified",
            SortField::Name | SortField::Other(_) => "name",
        }
        .to_owned(),
        descending: saved.direction == SortDirection::Desc,
        editor_theme: normalize_editor_theme(&saved.editor_theme)
            .unwrap_or_else(|| "chrome".to_owned()),
    }
}

/// The document to save for what the page shows now. Everything else comes from `base`:
/// settings this page has no control for, settings only a newer server knows, and a view or
/// order this version cannot show, until the user picks another one.
pub(super) fn build_preferences_payload(
    base: &PreferencesDocument,
    grid: bool,
    sort: &str,
    descending: bool,
    editor_theme: &str,
) -> PreferencesDocument {
    let shown = apply_preferences_from_server(base);
    let mut next = base.clone();
    if grid != shown.grid {
        next.view = if grid { ViewMode::Grid } else { ViewMode::List };
    }
    if sort != shown.sort {
        // Sorting by kind only exists in the page; the stored order stays as it is.
        if let Some(field) = SortField::known(sort) {
            next.sort = field;
        }
    }
    if descending != shown.descending {
        next.direction = if descending {
            SortDirection::Desc
        } else {
            SortDirection::Asc
        };
    }
    if is_valid_editor_theme(editor_theme) {
        next.editor_theme = editor_theme.to_owned();
    } else if !is_valid_editor_theme(&next.editor_theme) {
        next.editor_theme = "chrome".to_owned();
    }
    if next.locale.is_empty() {
        next.locale = "en".to_owned();
    }
    next
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PreferenceDesired {
    pub(super) grid: bool,
    pub(super) sort: String,
    pub(super) descending: bool,
    pub(super) editor_theme: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PreferenceSyncState {
    pub(super) in_flight: bool,
    /// What the server has stored; `None` until it answered.
    pub(super) server_doc: Option<PreferencesDocument>,
    pub(super) desired: Option<PreferenceDesired>,
    pub(super) last_error: Option<String>,
}

fn canonical_preferences(saved: &PreferencesDocument) -> PreferencesDocument {
    let shown = apply_preferences_from_server(saved);
    build_preferences_payload(
        saved,
        shown.grid,
        &shown.sort,
        shown.descending,
        &shown.editor_theme,
    )
}

impl PreferenceSyncState {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn hydrate(&mut self, server: &PreferencesDocument) -> Option<HydratedPreferences> {
        if self.server_doc.is_some() {
            return None;
        }
        self.reset();
        self.server_doc = Some(canonical_preferences(server));
        Some(apply_preferences_from_server(server))
    }

    /// The document that would store `desired`, if it differs from what is stored.
    fn unsaved(&self, desired: &PreferenceDesired) -> Option<PreferencesDocument> {
        let stored = self.server_doc.as_ref()?;
        let candidate = build_preferences_payload(
            stored,
            desired.grid,
            &desired.sort,
            desired.descending,
            &desired.editor_theme,
        );
        (candidate != *stored).then_some(candidate)
    }

    pub(super) fn queue_change(
        &mut self,
        grid: bool,
        sort: String,
        descending: bool,
        editor_theme: String,
    ) -> bool {
        if self.server_doc.is_none() {
            return false;
        }
        let next = PreferenceDesired {
            grid,
            sort,
            descending,
            editor_theme,
        };
        self.last_error = None;
        if self.in_flight {
            // Keep latest choice even if it reverts toward pre-flight server_doc;
            // once the active PUT finishes, take_next_payload reconciles against the new server_doc.
            self.desired = Some(next);
            return false;
        }
        self.in_flight = self.unsaved(&next).is_some();
        self.desired = self.in_flight.then_some(next);
        self.in_flight
    }

    pub(super) fn take_next_payload(&mut self) -> Option<PreferencesDocument> {
        if !self.in_flight {
            return None;
        }
        let payload = self.desired.as_ref().and_then(|next| self.unsaved(next));
        if payload.is_none() {
            self.desired = None;
            self.in_flight = false;
        }
        payload
    }

    pub(super) fn on_success(&mut self, saved: &PreferencesDocument) {
        self.server_doc = Some(canonical_preferences(saved));
        self.last_error = None;
        if let Some(next) = &self.desired {
            if self.unsaved(next).is_none() {
                self.desired = None;
            }
        }
    }

    pub(super) fn on_error(&mut self, message: String) {
        self.in_flight = false;
        self.last_error = Some(message);
    }

    pub(super) fn retry(&mut self) -> bool {
        if self.server_doc.is_none() || self.in_flight || self.desired.is_none() {
            return false;
        }
        self.last_error = None;
        self.in_flight = true;
        true
    }
}

/// Picks one permission of a policy, for example `|p| p.read`.
pub(super) type Permission = fn(&PolicyPermissions) -> Option<bool>;

/// Whether the account may do something. Denied until the policy has loaded, and when the
/// server did not record an answer.
pub(super) fn allows(policy: ApiResource<Loaded<PolicyDocument>>, permission: Permission) -> bool {
    policy.data.with(|policy| {
        policy
            .as_ref()
            .and_then(|policy| permission(&policy.permissions))
            == Some(true)
    })
}

pub(super) fn action_label(context: AppContext, kind: &str) -> String {
    tt(
        context,
        match kind {
            "rename" => "Rename",
            "move" => "Move",
            "copy" => "Copy",
            "delete" => "Delete",
            "archive" => "Create archive",
            "extract" => "Extract archive",
            "checksums" => "Checksums",
            "info" => "Info",
            "folder" => "New folder",
            "file" => "New file",
            _ => kind,
        },
    )
}

#[cfg(test)]
mod helper_tests {
    use super::*;
    use serde_json::json;

    fn preferences(document: Value) -> PreferencesDocument {
        serde_json::from_value(document).unwrap()
    }

    fn stored_preferences() -> Value {
        json!({
            "view": "gallery",
            "sort": "size",
            "direction": "desc",
            "show_hidden": true,
            "single_click": true,
            "natural_sort": false,
            "redirect_after_copy_move": true,
            "date_format": true,
            "editor_theme": "monokai",
            "locale": "de",
        })
    }

    #[test]
    fn saving_one_preference_keeps_the_others_and_the_format() {
        let mut sync = PreferenceSyncState::default();
        assert!(!sync.queue_change(true, "name".into(), false, "chrome".into()));
        let shown = sync.hydrate(&preferences(stored_preferences())).unwrap();
        assert!(shown.grid && shown.descending);
        assert_eq!(shown.sort, "size");
        assert!(sync.hydrate(&PreferencesDocument::default()).is_none());

        // Showing what is stored is not a change.
        assert!(!sync.queue_change(true, "size".into(), true, "monokai".into()));
        assert!(sync.queue_change(false, "size".into(), true, "monokai".into()));
        let payload = sync.take_next_payload().unwrap();
        let mut expected = stored_preferences();
        expected["view"] = json!("list");
        assert_eq!(json_body(&payload), expected);

        sync.on_success(&payload);
        assert!(sync.take_next_payload().is_none());
        assert!(!sync.in_flight);
    }

    #[test]
    fn preferences_of_a_newer_server_survive_a_save() {
        let mut stored = stored_preferences();
        stored["view"] = json!("columns");
        stored["density"] = json!("compact");
        let mut sync = PreferenceSyncState::default();
        let shown = sync.hydrate(&preferences(stored.clone())).unwrap();
        assert!(!shown.grid);
        assert!(sync.queue_change(false, "size".into(), true, "chrome".into()));
        let payload = json_body(&sync.take_next_payload().unwrap());
        stored["editor_theme"] = json!("chrome");
        assert_eq!(payload, stored);

        // Picking a view here replaces the one this version cannot show.
        assert!(!sync.queue_change(true, "size".into(), true, "chrome".into()));
        sync.on_success(&preferences(payload));
        assert_eq!(sync.take_next_payload().unwrap().view, ViewMode::Grid);
    }

    #[test]
    fn sorting_by_kind_is_not_stored() {
        let mut sync = PreferenceSyncState::default();
        sync.hydrate(&preferences(stored_preferences()));
        assert!(!sync.queue_change(true, "kind".into(), true, "monokai".into()));
    }

    #[test]
    fn failed_responses_carry_the_servers_message() {
        let failure = response_error(409, &json!({"code": "CONFLICT", "message": "exists"}));
        assert_eq!(
            (
                failure.status,
                failure.message.as_str(),
                failure.code.as_deref()
            ),
            (409, "exists", Some("CONFLICT"))
        );
        assert_eq!(response_error(412, &json!({"error": "old"})).message, "old");
        assert_eq!(response_error(502, &Value::Null).message, "Request failed");
    }

    #[test]
    fn csv_preview_parser_handles_quotes_delimiters_and_bounds_as_inert_text() {
        let raw = "\u{feff}name,note\r\n\"<script>alert(1)</script>\",\"hello, \"\"world\"\"\"\r\nrow2,val2\r\nrow3,val3\r\n";
        assert_eq!(detect_csv_delimiter(raw, "data.csv"), ',');
        assert_eq!(detect_csv_delimiter("a\tb\n1\t2\n", "data.tsv"), '\t');
        let parsed = parse_csv_preview(raw, ',', 2);
        assert_eq!(parsed.headers, vec!["name", "note"]);
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.total_rows, 3);
        assert!(parsed.truncated);
        assert_eq!(parsed.rows[0][0], "<script>alert(1)</script>");
        assert_eq!(parsed.rows[0][1], "hello, \"world\"");
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            af_web_core::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            af_web_core::api::set_active_server(None);
        }
    }

    #[test]
    fn subtitle_and_mcbrowser_direct_urls_route_active_peer_after_validation() {
        let _guard = ActiveServerGuard::new(None);
        assert_eq!(
            safe_subtitle_url("  /api/v1/auth/mcbrowser/subtitle?path=movies%2Fclip.vtt  ")
                .as_deref(),
            Some("/api/v1/auth/mcbrowser/subtitle?path=movies%2Fclip.vtt")
        );
        assert_eq!(
            mcbrowser_media_url_encoded("movies%2Fclip%201.mp4"),
            "/api/v1/auth/mcbrowser/media?path=movies%2Fclip%201.mp4"
        );
        assert_eq!(
            mcbrowser_preview_big_url_encoded("photos%2Fimg%201.png"),
            "/api/v1/auth/mcbrowser/preview/big?path=photos%2Fimg%201.png"
        );
        assert_eq!(
            mcbrowser_preview_thumb_url_encoded("photos%2Fimg%201.png"),
            "/api/v1/auth/mcbrowser/preview/thumb?path=photos%2Fimg%201.png"
        );
        assert_eq!(
            mcbrowser_download_url_encoded("docs%2Freport%201.pdf"),
            "/api/v1/auth/mcbrowser/download?path=docs%2Freport%201.pdf"
        );

        af_web_core::api::set_active_server(Some("media-2".into()));
        assert_eq!(
            safe_subtitle_url("  /api/v1/auth/mcbrowser/subtitle?path=movies%2Fclip.vtt  ")
                .as_deref(),
            Some("/api/v1/peers/media-2/auth/mcbrowser/subtitle?path=movies%2Fclip.vtt")
        );
        for bad in [
            "https://evil.example/sub.vtt",
            "javascript:alert(1)",
            "//evil.example/sub.vtt",
            "/api/v1/auth/mcbrowser/subtitle?path=../etc/passwd",
            "/api/v1/auth/mcbrowser/subtitle?path=clip.vtt\r\nX-Test: 1",
            "/api/v1/auth/mcbrowser/media?path=clip.vtt",
            "/api/v1/peers/other/auth/mcbrowser/subtitle?path=clip.vtt",
        ] {
            assert!(safe_subtitle_url(bad).is_none(), "{bad}");
        }
        assert_eq!(
            mcbrowser_media_url_encoded("movies%2Fclip%201.mp4"),
            "/api/v1/peers/media-2/auth/mcbrowser/media?path=movies%2Fclip%201.mp4"
        );
        assert_eq!(
            mcbrowser_preview_big_url_encoded("photos%2Fimg%201.png"),
            "/api/v1/peers/media-2/auth/mcbrowser/preview/big?path=photos%2Fimg%201.png"
        );
        assert_eq!(
            mcbrowser_preview_thumb_url_encoded("photos%2Fimg%201.png"),
            "/api/v1/peers/media-2/auth/mcbrowser/preview/thumb?path=photos%2Fimg%201.png"
        );
        assert_eq!(
            mcbrowser_download_url_encoded("docs%2Freport%201.pdf"),
            "/api/v1/peers/media-2/auth/mcbrowser/download?path=docs%2Freport%201.pdf"
        );
    }

    #[test]
    fn tus_upload_location_validates_exact_active_server_prefix_and_rejects_mismatches() {
        let origin = "https://panel.example.test";
        let hex = "0123456789abcdef0123456789abcdef";

        // Local server accepts local prefix only.
        assert_eq!(
            upload_location_for_server(
                &format!("/api/v1/auth/mcbrowser/uploads/{hex}"),
                origin,
                None
            )
            .unwrap(),
            format!("/api/v1/auth/mcbrowser/uploads/{hex}")
        );
        assert!(upload_location_for_server(
            &format!("/api/v1/peers/media-2/auth/mcbrowser/uploads/{hex}"),
            origin,
            None
        )
        .is_err());

        // Remote peer accepts only its exact prefixed path, never unprefixed local or another peer.
        assert_eq!(
            upload_location_for_server(
                &format!("/api/v1/peers/media-2/auth/mcbrowser/uploads/{hex}"),
                origin,
                Some("media-2")
            )
            .unwrap(),
            format!("/api/v1/peers/media-2/auth/mcbrowser/uploads/{hex}")
        );
        for bad in [
            format!("/api/v1/auth/mcbrowser/uploads/{hex}"),
            format!("/api/v1/peers/other-peer/auth/mcbrowser/uploads/{hex}"),
            format!("https://evil.example/api/v1/peers/media-2/auth/mcbrowser/uploads/{hex}"),
            format!("/api/v1/peers/media-2/auth/mcbrowser/uploads/{hex}?extra=1"),
            "/api/v1/peers/media-2/auth/mcbrowser/uploads/not-hex-32".to_string(),
        ] {
            assert!(
                upload_location_for_server(&bad, origin, Some("media-2")).is_err(),
                "{bad}"
            );
        }
    }
}
