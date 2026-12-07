use super::contracts::{grid_resource, use_api_typed_when, Records, UserRecord};
use super::settings::{draft_value, poll_resource_when, text, DraftSelect};
use crate::state::{app, json_rows, ActivePeerHealth, AppContext, PeerArea};
use crate::tabs::l10n::{
    format_count, locale, tt, tt_with, ConfirmDialog, DataGrid, Drawer, EmptyState, StatUnavailable,
};
use af_web_core::{api::ApiClient, draft::FormDraft, models::User};
use af_web_ui::{GridColumn, GridNoMatch, Icon, IconName, SkeletonBox};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, PartialEq)]
struct ParsedCreated {
    ms: f64,
    date_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CreatedFormatStyle {
    TileDate,
    GridDate,
    DrawerTimestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DeleteConfirmSpec {
    AccountWithEmail { username: String, email: String },
    AccountNameOnly(String),
    Fallback,
}

#[derive(Clone, Debug, PartialEq)]
struct NewestAccount {
    username: String,
    created: Option<ParsedCreated>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct UserDirectoryStats {
    total: usize,
    admins: usize,
    standard_users: usize,
    two_factor_enabled: usize,
    two_factor_disabled: usize,
    two_factor_pct: f64,
    local_count: usize,
    oauth_count: usize,
    newest: Option<NewestAccount>,
}

fn is_oauth_account(record: &UserRecord) -> bool {
    record.is_oauth || !record.google_id.is_empty()
}

fn role_catalog_key(role: &str) -> &str {
    match role {
        "admin" => "Administrator",
        "user" => "User",
        other => other,
    }
}

fn role_display(context: AppContext, value: &Value) -> String {
    let raw = text(value, "role");
    tt(context, role_catalog_key(&raw))
}

fn is_iso_date_only(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() == 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn parse_created_timestamp(raw: &str) -> Option<ParsedCreated> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_iso_date_only(trimmed) {
        let normalized = format!("{trimmed}T00:00:00Z");
        let ms = af_web_core::charts::parse_utc_timestamp_str_ms(&normalized)?;
        return Some(ParsedCreated {
            ms,
            date_only: true,
        });
    }
    let ms = af_web_core::charts::parse_utc_timestamp_str_ms(trimmed)?;
    Some(ParsedCreated {
        ms,
        date_only: false,
    })
}

fn created_sort_value(raw: &str) -> String {
    let Some(parsed) = parse_created_timestamp(raw) else {
        return String::new();
    };
    let Some((year, month, day, hour, minute, second)) =
        af_web_core::charts::utc_components_from_ms(parsed.ms)
    else {
        return String::new();
    };
    let millis = (parsed.ms.floor() as i64).rem_euclid(1000);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Formats `created_at` values for one locale and style. Each `Intl.DateTimeFormat`
/// is built at most once and reused for every value passed through this formatter.
///
/// Date-only values (`YYYY-MM-DD`) are shown as local midnight of that calendar day,
/// so they share the local-time formatter with full timestamps and never shift a day.
/// The only option variants are the year (tile dates in the current year omit it) and
/// the time (drawer timestamps that carry one), so a grid `rows` pass, which always
/// shows the year and never the time, builds exactly one formatter.
struct CreatedDateFormatter {
    locale: String,
    style: CreatedFormatStyle,
    /// Indexed by [`Self::slot_index`].
    formatters: [Option<CreatedFormatFn>; 4],
    #[cfg(target_arch = "wasm32")]
    now_year: Option<u32>,
    #[cfg(test)]
    built: usize,
}

#[cfg(target_arch = "wasm32")]
type CreatedFormatFn = js_sys::Function;

/// Host builds have no `Intl`; values use the UTC ISO fallback below.
#[cfg(not(target_arch = "wasm32"))]
struct CreatedFormatFn;

impl CreatedDateFormatter {
    fn new(locale: impl Into<String>, style: CreatedFormatStyle) -> Self {
        Self {
            locale: locale.into(),
            style,
            formatters: [None, None, None, None],
            #[cfg(target_arch = "wasm32")]
            now_year: None,
            #[cfg(test)]
            built: 0,
        }
    }

    fn slot_index(with_time: bool, include_year: bool) -> usize {
        usize::from(with_time) * 2 + usize::from(include_year)
    }

    /// The instant to format: date-only values become local midnight of their day.
    #[cfg(target_arch = "wasm32")]
    fn display_ms(parsed: ParsedCreated) -> f64 {
        if !parsed.date_only {
            return parsed.ms;
        }
        let Some((year, month, day, ..)) = af_web_core::charts::utc_components_from_ms(parsed.ms)
        else {
            return parsed.ms;
        };
        let Ok(year) = u32::try_from(year) else {
            return parsed.ms;
        };
        let date = js_sys::Date::new_with_year_month_day(year, month as i32 - 1, day as i32);
        if year < 100 {
            date.set_full_year(year);
        }
        let ms = date.get_time();
        if ms.is_finite() {
            ms
        } else {
            parsed.ms
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn display_ms(parsed: ParsedCreated) -> f64 {
        parsed.ms
    }

    fn include_year(&mut self, display_ms: f64) -> bool {
        if self.style != CreatedFormatStyle::TileDate {
            return true;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let now_year = *self
                .now_year
                .get_or_insert_with(|| js_sys::Date::new_0().get_full_year());
            js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(display_ms)).get_full_year()
                != now_year
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = display_ms;
            true
        }
    }

    fn build(&self, with_time: bool, include_year: bool) -> CreatedFormatFn {
        #[cfg(target_arch = "wasm32")]
        {
            let tag = af_web_core::i18n::bcp47_tag(&self.locale);
            let locales = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(tag));
            let options = js_sys::Object::new();
            let set = |key: &str, value: &str| {
                let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
            };
            set("month", "short");
            set("day", "numeric");
            if include_year {
                set("year", "numeric");
            }
            if with_time {
                set("hour", "numeric");
                set("minute", "2-digit");
            }
            js_sys::Intl::DateTimeFormat::new(&locales, &options).format()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (&self.locale, with_time, include_year);
            CreatedFormatFn
        }
    }

    fn format_parsed(&mut self, parsed: ParsedCreated) -> Option<String> {
        if !parsed.ms.is_finite() {
            return None;
        }
        let with_time = self.style == CreatedFormatStyle::DrawerTimestamp && !parsed.date_only;
        let display_ms = Self::display_ms(parsed);
        let include_year = self.include_year(display_ms);
        let slot = Self::slot_index(with_time, include_year);
        if self.formatters[slot].is_none() {
            self.formatters[slot] = Some(self.build(with_time, include_year));
            #[cfg(test)]
            {
                self.built += 1;
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(format_fn) = &self.formatters[slot] {
            let formatted = format_fn
                .call1(
                    &wasm_bindgen::JsValue::UNDEFINED,
                    &wasm_bindgen::JsValue::from_f64(display_ms),
                )
                .ok()
                .and_then(|value| value.as_string())
                .filter(|value| !value.trim().is_empty());
            if formatted.is_some() {
                return formatted;
            }
        }
        let (year, month, day, hour, minute, _) =
            af_web_core::charts::utc_components_from_ms(parsed.ms)?;
        if with_time {
            Some(format!(
                "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC"
            ))
        } else {
            Some(format!("{year:04}-{month:02}-{day:02}"))
        }
    }

    fn format_raw(&mut self, raw: &str, not_reported: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "Not reported" {
            return not_reported.to_owned();
        }
        if let Some(parsed) = parse_created_timestamp(trimmed) {
            if let Some(formatted) = self.format_parsed(parsed) {
                return formatted;
            }
        }
        trimmed.to_owned()
    }
}

fn format_created_ms(
    parsed: ParsedCreated,
    style: CreatedFormatStyle,
    active_locale: &str,
) -> Option<String> {
    CreatedDateFormatter::new(active_locale, style).format_parsed(parsed)
}

fn format_created_value(context: AppContext, raw: &str, style: CreatedFormatStyle) -> String {
    let not_reported = tt(context, "Not reported");
    let active_locale = locale(context);
    CreatedDateFormatter::new(active_locale, style).format_raw(raw, &not_reported)
}

fn delete_confirm_spec(selected: &Value) -> DeleteConfirmSpec {
    let username = text(selected, "username");
    let username = username.trim();
    let email = text(selected, "email");
    let email = email.trim();
    match (username.is_empty(), email.is_empty()) {
        (false, false) => DeleteConfirmSpec::AccountWithEmail {
            username: username.to_owned(),
            email: email.to_owned(),
        },
        (false, true) => DeleteConfirmSpec::AccountNameOnly(username.to_owned()),
        (true, false) => DeleteConfirmSpec::AccountNameOnly(email.to_owned()),
        (true, true) => DeleteConfirmSpec::Fallback,
    }
}

fn delete_confirm_message(context: AppContext, selected: &Value) -> String {
    match delete_confirm_spec(selected) {
        DeleteConfirmSpec::AccountWithEmail { username, email } => tt_with(
            context,
            "Users.deleteConfirmMessage",
            &[("username", &username), ("email", &email)],
        ),
        DeleteConfirmSpec::AccountNameOnly(name) => tt_with(
            context,
            "Users.deleteConfirmMessageNoEmail",
            &[("name", &name)],
        ),
        DeleteConfirmSpec::Fallback => tt(
            context,
            "The selected account and its access will be removed. Your own account and the last administrator are protected.",
        ),
    }
}

fn summarize_users(users: &[Value]) -> UserDirectoryStats {
    let mut stats = UserDirectoryStats {
        total: users.len(),
        ..Default::default()
    };
    let mut newest_candidate: Option<(Option<ParsedCreated>, i64, String)> = None;

    for value in users {
        let record = super::contracts::decode::<UserRecord>(value);
        if record.role == "admin" {
            stats.admins += 1;
        }
        if record.totp_enabled {
            stats.two_factor_enabled += 1;
        }
        if is_oauth_account(&record) {
            stats.oauth_count += 1;
        }
        let label = if !record.username.trim().is_empty() {
            record.username.trim().to_owned()
        } else {
            record.email.trim().to_owned()
        };
        if !label.is_empty() {
            let created = parse_created_timestamp(&record.created_at);
            let replaces = match (&newest_candidate, created) {
                (None, _) => true,
                (Some((Some(best), best_id, _)), Some(cand)) => {
                    cand.ms > best.ms || (cand.ms == best.ms && record.id > *best_id)
                }
                (Some((None, _, _)), Some(_)) => true,
                (Some((Some(_), _, _)), None) => false,
                (Some((None, best_id, _)), None) => record.id > *best_id,
            };
            if replaces {
                newest_candidate = Some((created, record.id, label));
            }
        }
    }

    stats.standard_users = stats.total.saturating_sub(stats.admins);
    stats.two_factor_disabled = stats.total.saturating_sub(stats.two_factor_enabled);
    stats.local_count = stats.total.saturating_sub(stats.oauth_count);
    stats.two_factor_pct = if stats.total == 0 {
        0.0
    } else {
        (stats.two_factor_enabled as f64 / stats.total as f64) * 100.0
    };
    stats.newest =
        newest_candidate.map(|(created, _, username)| NewestAccount { username, created });
    stats
}

/// B123.3 (r10) [SA4][SB3]: a tile sub-line cut into segments so each hyphenated word ("two-factor",
/// "Zwei-Faktor") is its own `nowrap` segment and never breaks at its hyphen; everything else wraps as before.
/// The flag is true for a hyphenated word. AF Inter has no U+2011 (non-breaking hyphen) glyph, so the catalogs
/// keep the plain hyphen.
fn hyphenated_word_segments(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut push = |piece: &str, keep: bool| match out.last_mut() {
        Some((last, false)) if !keep => last.push_str(piece),
        _ => out.push((piece.to_string(), keep)),
    };
    let mut rest = text;
    while !rest.is_empty() {
        let is_space = rest.starts_with(char::is_whitespace);
        let end = rest
            .find(|c: char| c.is_whitespace() != is_space)
            .unwrap_or(rest.len());
        let (piece, tail) = rest.split_at(end);
        let chars: Vec<char> = piece.chars().collect();
        let hyphenated = !is_space
            && chars
                .windows(3)
                .any(|w| w[1] == '-' && w[0].is_alphanumeric() && w[2].is_alphanumeric());
        push(piece, hyphenated);
        rest = tail;
    }
    out
}

/// The sub-line text with each hyphenated word kept whole (`.af-us-nowrap`).
fn keep_hyphenated_words(text: String) -> impl IntoView {
    hyphenated_word_segments(&text)
        .into_iter()
        .map(|(piece, keep)| {
            if keep {
                view! { <span class="af-us-nowrap">{piece}</span> }.into_any()
            } else {
                view! { {piece} }.into_any()
            }
        })
        .collect_view()
}

fn user_avatar_initial(username: &str, email: &str) -> String {
    let source = if !username.trim().is_empty() {
        username.trim()
    } else {
        email.trim()
    };
    source
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_string())
}

fn safe_avatar_url(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if (trimmed.starts_with("https://") && trimmed.len() > "https://".len())
        || (trimmed.starts_with('/') && !trimmed.starts_with("//") && !trimmed.starts_with("/\\"))
    {
        Some(trimmed)
    } else {
        None
    }
}

fn user_row(value: Value) -> Value {
    let record = super::contracts::decode::<super::contracts::UserRecord>(&value);
    let user: User = record.user();
    let mut row = serde_json::to_value(&record).unwrap_or_default();
    row["two_factor"] = json!(if user.totp_enabled { "Enabled" } else { "Off" });
    row["two_factor_tone"] = json!(if user.totp_enabled { "ok" } else { "faint" });
    row["oauth"] = json!(if is_oauth_account(&record) {
        "OAuth"
    } else {
        "Local"
    });
    row["created"] = json!(if record.created_at.is_empty() {
        "Not reported"
    } else {
        &record.created_at
    });
    row["created_sort"] = json!(created_sort_value(&record.created_at));
    row
}

/// D30: a reachable peer (healthy or limited) that withholds the Users read grant gets the page's own
/// sentence. Unreachable, revoked, incompatible and no-grant peers keep the shared peer-health copy.
fn should_use_users_forbidden_copy(health: Option<ActivePeerHealth>, can_read: bool) -> bool {
    matches!(
        health,
        Some(ActivePeerHealth::Healthy | ActivePeerHealth::Limited)
    ) && !can_read
}

fn users_block_reason(context: AppContext, write: bool) -> Option<String> {
    let can_read = context.peer_access(PeerArea::Users).allows_read();
    if should_use_users_forbidden_copy(context.active_peer_health(), can_read) {
        if let Some(peer) = context.active_server_name() {
            return Some(tt_with(
                context,
                "Users.forbiddenOnPeer",
                &[("peer", &peer)],
            ));
        }
    }
    context.area_block_reason(PeerArea::Users, write)
}

/// D28: the directory's designed no-match state (icon, title, hint). DataGrid hides the table and the
/// keyboard-hint footer while a search matches nothing, and keeps sort, cursor and scroll (D27).
fn users_no_match() -> GridNoMatch {
    GridNoMatch::new("Users.noMatchTitle", "Users.noMatchHint").icon(IconName::Users)
}

fn users_note_text(first: &str, second: &str) -> String {
    let sep = super::audit::audit_sentence_separator(first);
    format!("{first}{sep}{second}")
}

fn last_administrator(selected: &Value, users: &[Value]) -> bool {
    let selected = super::contracts::decode::<super::contracts::UserRecord>(selected);
    selected.role == "admin"
        && users
            .iter()
            .map(super::contracts::decode::<super::contracts::UserRecord>)
            .filter(|user| user.role == "admin")
            .count()
            <= 1
}

fn is_self_selected_user(is_remote: bool, local_user: Option<&Value>, selected: &Value) -> bool {
    if is_remote {
        return false;
    }
    let Some(local_user) = local_user else {
        return false;
    };
    let same_id = !local_user["id"].is_null() && local_user["id"] == selected["id"];
    let same_username = local_user["username"]
        .as_str()
        .filter(|name| !name.is_empty())
        .is_some_and(|name| selected["username"].as_str() == Some(name));
    same_id || same_username
}

#[component]
pub fn UsersTab() -> impl IntoView {
    let context = app();
    view! {
        <section class="af-page af-users" data-ui="v2">
            <Show
                when=move || context.is_admin()
                fallback=move || {
                    view! {
                        <div class="af-v2-panel af-v2-panel--pad">
                            <EmptyState icon=IconName::Users title="Common.adminRequired" />
                        </div>
                    }
                }
            >
                <UsersAdminContent />
            </Show>
        </section>
    }
}

#[component]
fn UsersAdminContent() -> impl IntoView {
    let context = app();
    let can_read_users = Signal::derive(move || context.can_read_area(PeerArea::Users));
    let user_records = use_api_typed_when::<Records<UserRecord>>(
        can_read_users,
        Signal::derive(|| "/api/v1/admin/users".to_string()),
    );
    let users = grid_resource(user_records);
    poll_resource_when(users, 30_000, move || {
        context.can_read_area_untracked(PeerArea::Users)
    });
    let selected = RwSignal::new(Value::Null);
    let inspector = RwSignal::new(false);
    let remove = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let avatar_failed = RwSignal::new(false);
    let has_loaded = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let draft = RwSignal::new(FormDraft::new(json!({"role":"user"})));
    let initial_loading = Signal::derive(move || {
        users.loading.get() && !has_loaded.get() && users.error.with(Option::is_none)
    });
    let load_failed_empty =
        Signal::derive(move || users.error.with(Option::is_some) && !has_loaded.get());
    let stats = Memo::new(move |_| summarize_users(&json_rows(&users.data.get())));
    let rows = Memo::new(move |_| {
        let active_locale = locale(context);
        let not_reported = tt(context, "Not reported");
        let mut created_formatter =
            CreatedDateFormatter::new(active_locale, CreatedFormatStyle::GridDate);
        json_rows(&users.data.get())
            .into_iter()
            .map(user_row)
            .map(|mut row| {
                for field in ["two_factor", "oauth"] {
                    row[format!("{field}_label")] =
                        json!(tt(context, row[field].as_str().unwrap_or_default()));
                }
                let created_label = created_formatter
                    .format_raw(row["created"].as_str().unwrap_or_default(), &not_reported);
                row["created_label"] = json!(created_label);
                let role_key = role_catalog_key(row["role"].as_str().unwrap_or_default());
                row["role_label"] = json!(tt(context, role_key));
                row
            })
            .collect::<Vec<_>>()
    });
    let self_selected = Signal::derive(move || {
        let is_remote = context.is_remote();
        let current = selected.get();
        context
            .user
            .with(|user| is_self_selected_user(is_remote, user.as_ref(), &current))
    });
    let last_admin = Signal::derive(move || {
        selected.with(|user| last_administrator(user, &json_rows(&users.data.get())))
    });
    let can_write_users = Signal::derive(move || context.can_write_area(PeerArea::Users));
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Users);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        inspector.set(false);
        remove.set(false);
        busy.set(false);
        avatar_failed.set(false);
        has_loaded.set(false);
        selected.set(Value::Null);
    });
    Effect::new(move |_| {
        if !can_read_users.get() {
            has_loaded.set(false);
        } else if !users.loading.get() && users.error.with(Option::is_none) {
            has_loaded.set(true);
        }
    });
    Effect::new(move |_| {
        let _ = selected.with(|v| (v["id"].clone(), text(v, "avatar_url")));
        avatar_failed.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Users) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            remove.set(false);
        }
    });
    Effect::new(move |_| {
        let id = selected.with(|value| value["id"].clone());
        if !id.is_null() {
            if let Some(user) = json_rows(&users.data.get())
                .into_iter()
                .find(|user| user["id"] == id)
            {
                draft.update(|d| d.apply_server_refresh(json!({"role":user["role"]})));
            }
        }
    });
    let save_role = Callback::new(move |()| {
        if busy.get_untracked()
            || self_selected.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(crate::state::PeerArea::Users)
        {
            return;
        }
        let id = selected.with_untracked(|row| row["id"].as_i64());
        let Some(id) = id else {
            return;
        };
        let mut saved_user = selected.with_untracked(super::contracts::decode::<UserRecord>);
        let sent = draft_value(draft);
        if !matches!(sent["role"].as_str(), Some("admin" | "user")) {
            return;
        }
        if last_admin.get_untracked() && sent["role"] != "admin" {
            context.toast(tt(context, "Keep at least one administrator"), true);
            return;
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let users_grant = context.area_revocation_epoch_untracked(PeerArea::Users);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .put(&format!("/api/v1/admin/users/{id}/role"), Some(&sent))
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Users) != users_grant
                || !context.can_write_area_untracked(PeerArea::Users)
            {
                return;
            }
            match result {
                Ok(_) => {
                    draft.update(|d| {
                        let _ = d.acknowledge_saved(&sent, sent.clone());
                    });
                    saved_user.role = text(&sent, "role");
                    let mut cached = user_records.data.get_untracked();
                    let rows = match &mut cached {
                        Records::List(rows) => rows,
                        Records::Envelope(envelope) => &mut envelope.items,
                    };
                    if let Some(user) = rows.iter_mut().find(|user| user.id == id) {
                        user.role = saved_user.role.clone();
                    } else {
                        rows.push(saved_user);
                    }
                    // The grid is a separate JSON mirror of the typed resource.
                    // Publish both before selected can re-enter the draft effect.
                    let grid_data = serde_json::to_value(&cached).unwrap_or_default();
                    user_records.commit(cached);
                    users.data.set(grid_data);
                    selected.update(|value| value["role"] = sent["role"].clone());
                    context.toast(tt(context, "User role updated"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    let delete = Callback::new(move |()| {
        if busy.get_untracked()
            || self_selected.get_untracked()
            || last_admin.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(crate::state::PeerArea::Users)
        {
            return;
        }
        let Some(id) = selected.with_untracked(|row| row["id"].as_i64()) else {
            return;
        };
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let users_grant = context.area_revocation_epoch_untracked(PeerArea::Users);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .delete(&format!("/api/v1/admin/users/{id}"), None)
                .await;
            if busy.try_get_untracked().is_none()
                || action_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Users) != users_grant
                || !context.can_write_area_untracked(PeerArea::Users)
            {
                return;
            }
            match result {
                Ok(response) => {
                    users.refresh();
                    remove.set(false);
                    inspector.set(false);
                    let pending = response["cleanup_pending"].as_bool().unwrap_or_default();
                    let message = if pending {
                        "User deleted. Storage cleanup is pending."
                    } else {
                        "User deleted"
                    };
                    context.toast(tt(context, message), pending);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });
    view! {
        <header class="af-v2-intro">
            <div class="af-us-intro-copy min-w-0">
                <div class="af-v2-intro-title">
                    <h2>{move || tt(context, "Tabs.usersHeading")}</h2>
                    <span class="af-v2-chip af-v2-chip--sm">
                        <Icon name=IconName::ShieldCheck />
                        <span>{move || tt(context, "RBAC enforced")}</span>
                    </span>
                </div>
                // B123.2 (r8): the intro line shows in every state, like Quotas and Audit.
                // Forbidden, loading and failed loads get a neutral line with no
                // "Select a user…" prompt; the callouts below say what went wrong.
                <p class="af-v2-lede">
                    {move || {
                        if !can_read_users.get()
                            || initial_loading.get()
                            || load_failed_empty.get()
                            || users.error.with(Option::is_some)
                        {
                            tt(context, "Users.ledeNeutral")
                        } else {
                            let count = stats.with(|s| s.total);
                            if count == 0 {
                                tt(context, "Users.ledeEmpty")
                            } else if count == 1 {
                                tt(context, "Users.ledeOne")
                            } else {
                                let count_str = format_count(count as u64);
                                tt_with(context, "Users.lede", &[("count", &count_str)])
                            }
                        }
                    }}
                </p>
            </div>
            <div class="af-v2-intro-actions">
                <button
                    type="button"
                    class="af-v2-btn"
                    disabled=move || !can_read_users.get()
                    aria-busy=move || users.loading.get().to_string()
                    title=move || {
                        users_block_reason(context, false)
                            .unwrap_or_default()
                    }
                    on:click=move |_| {
                        if can_read_users.get_untracked() && !users.loading.get_untracked() {
                            users.refresh();
                        }
                    }
                    aria-label=move || tt(context, "Refresh users")
                >
                    <Icon name=IconName::RefreshCw />
                    <span>{move || tt(context, "Common.refresh")}</span>
                </button>
            </div>
        </header>

        <Show when=move || !can_read_users.get()>
            <div role="status" class="af-v2-callout af-us-callout" data-tone="warn">
                <Icon name=IconName::TriangleAlert />
                <span>
                    {move || {
                        users_block_reason(context, false)
                            .unwrap_or_default()
                    }}
                </span>
            </div>
        </Show>

        <Show when=move || can_read_users.get() && users.error.with(Option::is_some)>
            <div role="alert" class="af-v2-callout af-us-callout af-us-error" data-tone="bad">
                <Icon name=IconName::CircleAlert />
                <span class="af-us-error-msg">
                    {move || users.error.get().map(|error| tt(context, &error.message))}
                </span>
                <button
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-variant="ghost"
                    aria-busy=move || users.loading.get().to_string()
                    on:click=move |_| {
                        if can_read_users.get_untracked() && !users.loading.get_untracked() {
                            users.refresh();
                        }
                    }
                >
                    {move || tt(context, "Common.retry")}
                </button>
            </div>
        </Show>

        <Show when=move || can_read_users.get()>
            <Show
                when=move || !initial_loading.get()
                fallback=move || {
                    view! {
                        <div class="af-v2-stats" aria-hidden="true">
                            {(0..4)
                                .map(|_| {
                                    view! {
                                        <div class="af-v2-stat af-us-stat-skeleton">
                                            <SkeletonBox class="af-us-skel-k" />
                                            <SkeletonBox class="af-us-skel-v" />
                                            <SkeletonBox class="af-us-skel-s" />
                                        </div>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                }
            >
                // B123.3 (r9) [O3][S2]: a failed load shows a dash in each tile, plus an invisible
                // (`visibility: hidden`, `aria-hidden`) copy of the tile's sub-line, built from the same
                // template with zero values (and the meter on Two-factor), so the tile wraps and keeps the
                // height it has when loaded. D55 (r11): `StatUnavailable` lays a muted "Unavailable" sub-line
                // over that copy, so the tile says what the dash means and keeps its height.
                <div class="af-v2-stats">
                    <div class="af-v2-stat">
                        <div class="af-v2-stat-label">
                            <Icon name=IconName::Users />
                            <span>{move || tt(context, "Users.statAccounts")}</span>
                        </div>
                        <Show
                            when=move || !load_failed_empty.get()
                            fallback=move || {
                                view! {
                                    <div class="af-v2-stat-value af-v2-stat-value--empty">"—"</div>
                                    <StatUnavailable>
                                        <div
                                            class="af-v2-stat-sub af-v2-stat-reserve"
                                            aria-hidden="true"
                                        >
                                            {move || tt(context, "Users.noAccountsYet")}
                                        </div>
                                    </StatUnavailable>
                                }
                            }
                        >
                            <div class="af-v2-stat-value">
                                {move || format_count(stats.with(|s| s.total) as u64)}
                            </div>
                            <div class="af-v2-stat-sub">
                                {move || {
                                    let active_locale = locale(context);
                                    stats.with(|s| match &s.newest {
                                        Some(newest) => {
                                            let date = newest.created.and_then(|created| {
                                                format_created_ms(
                                                    created,
                                                    CreatedFormatStyle::TileDate,
                                                    &active_locale,
                                                )
                                            });
                                            match date {
                                                Some(date) => tt_with(
                                                    context,
                                                    "Users.newestAccount",
                                                    &[
                                                        ("username", &newest.username),
                                                        ("date", &date),
                                                    ],
                                                ),
                                                None => tt_with(
                                                    context,
                                                    "Users.newestAccountNoDate",
                                                    &[("username", &newest.username)],
                                                ),
                                            }
                                        }
                                        None => tt(context, "Users.noAccountsYet"),
                                    })
                                }}
                            </div>
                        </Show>
                    </div>

                    <div class="af-v2-stat">
                        <div class="af-v2-stat-label">
                            <Icon name=IconName::ShieldCheck />
                            <span>{move || tt(context, "Users.statAdmins")}</span>
                        </div>
                        <Show
                            when=move || !load_failed_empty.get()
                            fallback=move || {
                                view! {
                                    <div class="af-v2-stat-value af-v2-stat-value--empty">"—"</div>
                                    <StatUnavailable>
                                        <div
                                            class="af-v2-stat-sub af-v2-stat-reserve"
                                            aria-hidden="true"
                                        >
                                            {move || {
                                                tt_with(context, "Users.standardUsers", &[("count", "0")])
                                            }}
                                        </div>
                                    </StatUnavailable>
                                }
                            }
                        >
                            <div class="af-v2-stat-value">
                                {move || format_count(stats.with(|s| s.admins) as u64)}
                            </div>
                            <div class="af-v2-stat-sub">
                                {move || {
                                    let standard = stats.with(|s| s.standard_users);
                                    if standard == 1 {
                                        tt(context, "Users.standardUserOne")
                                    } else {
                                        let count_str = format_count(standard as u64);
                                        tt_with(
                                            context,
                                            "Users.standardUsers",
                                            &[("count", &count_str)],
                                        )
                                    }
                                }}
                            </div>
                        </Show>
                    </div>

                    <div class="af-v2-stat">
                        <div class="af-v2-stat-label">
                            <Icon name=IconName::KeyRound />
                            <span>{move || tt(context, "Users.twoFactor")}</span>
                        </div>
                        <Show
                            when=move || !load_failed_empty.get()
                            fallback=move || {
                                view! {
                                    <div class="af-v2-stat-value af-v2-stat-value--empty">"—"</div>
                                    <StatUnavailable>
                                        <div
                                            class="af-v2-meter af-v2-stat-reserve"
                                            aria-hidden="true"
                                        ></div>
                                        // The loaded line's count template, dot included (it wraps with it).
                                        <div
                                            class="af-v2-stat-sub af-v2-stat-reserve"
                                            aria-hidden="true"
                                        >
                                            <span class="af-v2-dot" data-tone="warn"></span>
                                            <span>
                                                {move || {
                                                    keep_hyphenated_words(
                                                        tt_with(
                                                            context,
                                                            "Users.withoutTwoFactor",
                                                            &[("count", "0")],
                                                        ),
                                                    )
                                                }}
                                            </span>
                                        </div>
                                    </StatUnavailable>
                                }
                            }
                        >
                            <div class="af-v2-stat-value">
                                <span>
                                    {move || {
                                        format_count(stats.with(|s| s.two_factor_enabled) as u64)
                                    }}
                                </span>
                                " "
                                <span class="af-v2-stat-unit">
                                    {move || {
                                        let total_str =
                                            format_count(stats.with(|s| s.total) as u64);
                                        tt_with(
                                            context,
                                            "Users.ofTotal",
                                            &[("total", &total_str)],
                                        )
                                    }}
                                </span>
                            </div>
                            <div class="af-v2-meter" data-tone="ok" aria-hidden="true">
                                <span
                                    class="af-v2-meter-fill"
                                    style:width=move || {
                                        format!("{:.1}%", stats.with(|s| s.two_factor_pct))
                                    }
                                ></span>
                            </div>
                            <div class="af-v2-stat-sub">
                                {move || {
                                    let (total, without) =
                                        stats.with(|s| (s.total, s.two_factor_disabled));
                                    if without > 0 {
                                        let label = if without == 1 {
                                            tt(context, "Users.withoutTwoFactorOne")
                                        } else {
                                            let count_str = format_count(without as u64);
                                            tt_with(
                                                context,
                                                "Users.withoutTwoFactor",
                                                &[("count", &count_str)],
                                            )
                                        };
                                        view! {
                                            <span
                                                class="af-v2-dot"
                                                data-tone="warn"
                                                aria-hidden="true"
                                            ></span>
                                            <span>{keep_hyphenated_words(label)}</span>
                                        }
                                        .into_any()
                                    } else if total > 0 {
                                        view! {
                                            <span>
                                                {keep_hyphenated_words(
                                                    tt(context, "Users.allTwoFactor"),
                                                )}
                                            </span>
                                        }
                                        .into_any()
                                    } else {
                                        view! {
                                            <span>
                                                {keep_hyphenated_words(
                                                    tt_with(
                                                        context,
                                                        "Users.withoutTwoFactor",
                                                        &[("count", "0")],
                                                    ),
                                                )}
                                            </span>
                                        }
                                        .into_any()
                                    }
                                }}
                            </div>
                        </Show>
                    </div>

                    <div class="af-v2-stat">
                        <div class="af-v2-stat-label">
                            <Icon name=IconName::LogIn />
                            <span>{move || tt(context, "Users.signIn")}</span>
                        </div>
                        <Show
                            when=move || !load_failed_empty.get()
                            fallback=move || {
                                view! {
                                    <div class="af-v2-stat-value af-v2-stat-value--empty">"—"</div>
                                    <StatUnavailable>
                                        <div
                                            class="af-v2-stat-sub af-v2-stat-reserve"
                                            aria-hidden="true"
                                        >
                                            {move || tt(context, "Users.signInSub")}
                                        </div>
                                    </StatUnavailable>
                                }
                            }
                        >
                            <div class="af-v2-stat-value af-us-signin-val">
                                <span>
                                    {move || format_count(stats.with(|s| s.local_count) as u64)}
                                </span>
                                " "
                                <span class="af-v2-stat-unit">
                                    {move || tt(context, "Users.signInLocalUnit")}
                                </span>
                                " "
                                <span class="af-us-sep" aria-hidden="true">"·"</span>
                                " "
                                <span>
                                    {move || format_count(stats.with(|s| s.oauth_count) as u64)}
                                </span>
                                " "
                                <span class="af-v2-stat-unit">
                                    {move || tt(context, "OAuth")}
                                </span>
                            </div>
                            <div class="af-v2-stat-sub">
                                {move || tt(context, "Users.signInSub")}
                            </div>
                        </Show>
                    </div>
                </div>
            </Show>

            <section class="af-v2-panel af-v2-panel--pad">
                <div class="af-v2-panel-head">
                    <h3>
                        <span>{move || tt(context, "User directory")}</span>
                        <Show when=move || !initial_loading.get() && !load_failed_empty.get()>
                            <span class="af-v2-meta af-v2-panel-count">
                                {move || {
                                    let count = stats.with(|s| s.total);
                                    if count == 1 {
                                        tt(context, "Users.accountCountOne")
                                    } else {
                                        let count_str = format_count(count as u64);
                                        tt_with(
                                            context,
                                            "Users.accountCount",
                                            &[("count", &count_str)],
                                        )
                                    }
                                }}
                            </span>
                        </Show>
                    </h3>
                </div>
                <Show
                    when=move || !initial_loading.get()
                    fallback=move || {
                        view! {
                            <div
                                role="status"
                                aria-label=move || tt(context, "Common.loading")
                                class="af-us-grid-skeleton"
                            >
                                <SkeletonBox class="af-us-skel-search" />
                                {(0..5)
                                    .map(|_| view! { <SkeletonBox class="af-us-skel-row" /> })
                                    .collect_view()}
                            </div>
                        }
                    }
                >
                    <Show
                        when=move || !rows.with(Vec::is_empty)
                        fallback=move || {
                            view! {
                                <EmptyState
                                    icon=IconName::Users
                                    title=Signal::derive(move || {
                                        if load_failed_empty.get() {
                                            "Users.loadErrorTitle".to_string()
                                        } else {
                                            "Users.noAccountsYet".to_string()
                                        }
                                    })
                                    description=Signal::derive(move || {
                                        if load_failed_empty.get() {
                                            "Users.emptyErrorHint".to_string()
                                        } else {
                                            "Users.emptyHint".to_string()
                                        }
                                    })
                                />
                            }
                        }
                    >
                        <DataGrid
                            label="User directory"
                            rows=Signal::from(rows)
                            row_key="id"
                            no_match=users_no_match()
                            selected=Signal::derive(move || {
                                inspector
                                    .get()
                                    .then(|| selected.with(|v| text(v, "id")))
                                    .filter(|id| !id.is_empty())
                            })
                            columns=vec![
                                GridColumn::new("username", "Username")
                                    .lead()
                                    .with_sub("email")
                                    .medium(),
                                GridColumn::new("role_label", "Role")
                                    .chip()
                                    .plain_when(["user"])
                                    .medium(),
                                GridColumn::new("two_factor_label", "Users.twoFactor")
                                    .with_tone("two_factor_tone"),
                                GridColumn::new("oauth_label", "Users.signIn"),
                                GridColumn::new("created_label", "Created")
                                    .sort_by("created_sort")
                                    .medium(),
                                GridColumn::numeric("id", "ID")
                                    .narrow()
                                    .faint()
                                    .align_end(),
                            ]
                            on_select=Callback::new(move |row: Value| {
                                if busy.get_untracked() {
                                    return;
                                }
                                avatar_failed.set(false);
                                draft.update(|d| d.mark_saved(json!({"role":row["role"]})));
                                selected.set(row);
                                inspector.set(true);
                            })
                        />
                    </Show>
                </Show>
            </section>
        </Show>

        <Show when=move || {
            can_read_users.get() && !initial_loading.get() && !load_failed_empty.get()
        }>
            <p class="af-v2-note">
                <Icon name=IconName::Info />
                <span>
                    {move || {
                        users_note_text(
                            &tt(
                                context,
                                "New users are provisioned through the configured sign-in provider. This server has no local account creation, password reset, or account locking API.",
                            ),
                            &tt(context, "Users.rolesNote"),
                        )
                    }}
                </span>
            </p>
        </Show>

        <Drawer open=inspector title="Manage user">
            <div class="af-v2-sheet-head">
                <span class="af-v2-avatar af-v2-avatar--lg" aria-hidden="true">
                    {move || {
                        let avatar = selected.with(|v| text(v, "avatar_url"));
                        if !avatar_failed.get() {
                            if let Some(src) = safe_avatar_url(&avatar) {
                                let src = src.to_string();
                                return view! {
                                    <img
                                        src=src
                                        alt=""
                                        on:error=move |_| avatar_failed.set(true)
                                    />
                                }
                                .into_any();
                            }
                        }
                        let initial = selected.with(|v| {
                            user_avatar_initial(&text(v, "username"), &text(v, "email"))
                        });
                        view! { <span>{initial}</span> }.into_any()
                    }}
                </span>
                <div class="af-us-sheet-identity min-w-0">
                    <h3 class="af-v2-sheet-title">
                        {move || selected.with(|v| text(v, "username"))}
                    </h3>
                    <Show when=move || selected.with(|v| !text(v, "email").trim().is_empty())>
                        <p class="af-v2-sheet-sub">
                            {move || selected.with(|v| text(v, "email"))}
                        </p>
                    </Show>
                </div>
                <div class="af-v2-sheet-chips">
                    {move || {
                        let enabled = selected.with(|v| text(v, "two_factor") == "Enabled");
                        if enabled {
                            view! {
                                <span class="af-v2-chip af-v2-chip--sm" data-tone="ok">
                                    <Icon name=IconName::KeyRound />
                                    <span>{tt(context, "Users.twoFactorOn")}</span>
                                </span>
                            }
                            .into_any()
                        } else {
                            view! {
                                <span class="af-v2-chip af-v2-chip--sm">
                                    <span>{tt(context, "Users.twoFactorOff")}</span>
                                </span>
                            }
                            .into_any()
                        }
                    }}
                    <span class="af-v2-chip af-v2-chip--sm">
                        {move || {
                            let is_oauth = selected.with(|v| text(v, "oauth") == "OAuth");
                            if is_oauth {
                                tt(context, "Users.oauthSignIn")
                            } else {
                                tt(context, "Users.localSignIn")
                            }
                        }}
                    </span>
                    <span class="af-v2-chip af-v2-chip--sm">
                        {move || selected.with(|v| role_display(context, v))}
                    </span>
                </div>
            </div>

            <div class="af-us-sheet-body">
                <Show when=move || self_selected.get()>
                    <div class="af-v2-sheet-section">
                        <div role="status" class="af-v2-callout af-us-callout" data-tone="warn">
                            <Icon name=IconName::CircleAlert />
                            <span>
                                <strong>{move || tt(context, "Users.thisIsYourAccount")}</strong>
                                " "
                                {move || {
                                    tt(
                                        context,
                                        "Your own account cannot be demoted or deleted here.",
                                    )
                                }}
                            </span>
                        </div>
                    </div>
                </Show>

                <Show when=move || !self_selected.get()>
                    <div class="af-v2-sheet-section">
                        <h4>{move || tt(context, "Role")}</h4>
                        <Show when=move || !can_write_users.get()>
                            <div role="status" class="af-v2-callout af-us-callout" data-tone="warn">
                                <Icon name=IconName::TriangleAlert />
                                <span>
                                    {move || {
                                        users_block_reason(context, true)
                                            .unwrap_or_default()
                                    }}
                                </span>
                            </div>
                        </Show>
                        <Show when=move || can_write_users.get() && last_admin.get()>
                            <div role="status" class="af-v2-callout af-us-callout" data-tone="warn">
                                <Icon name=IconName::TriangleAlert />
                                <span>{move || tt(context, "Keep at least one administrator")}</span>
                            </div>
                        </Show>
                        <div class="af-v2-field">
                            <DraftSelect
                                draft
                                field="role"
                                label="Role"
                                options=vec![("admin", "Administrator"), ("user", "User")]
                                disabled=Signal::derive(move || !can_write_users.get())
                                hide_label=true
                            />
                            <p class="af-v2-hint">{move || tt(context, "Users.roleHint")}</p>
                        </div>
                        <div class="af-v2-sheet-actions">
                            <button
                                type="button"
                                class="af-v2-btn-primary"
                                disabled=move || {
                                    busy.get()
                                        || !can_write_users.get()
                                        || !draft.with(FormDraft::is_dirty)
                                }
                                title=move || {
                                    users_block_reason(context, true)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| save_role.run(())
                            >
                                {move || {
                                    if busy.get() {
                                        tt(context, "Common.saving")
                                    } else {
                                        tt(context, "Update role")
                                    }
                                }}
                            </button>
                            <button
                                type="button"
                                class="af-v2-btn"
                                data-variant="ghost"
                                disabled=move || busy.get() || !draft.with(FormDraft::is_dirty)
                                on:click=move |_| draft.update(FormDraft::reset)
                            >
                                {move || tt(context, "Common.discardChanges")}
                            </button>
                            <span
                                role="status"
                                class="af-us-draft-state"
                                data-dirty=move || draft.with(FormDraft::is_dirty).then_some("true")
                            >
                                {move || {
                                    if draft.with(FormDraft::is_dirty) {
                                        // B123.4: the drawer holds one pending change (the
                                        // role), so it reads like Quotas' singular label.
                                        tt(context, "Quotas.unsavedChange")
                                    } else {
                                        tt(context, "Common.upToDate")
                                    }
                                }}
                            </span>
                        </div>
                    </div>
                </Show>

                <div class="af-v2-sheet-section">
                    <h4>{move || tt(context, "Users.accountSection")}</h4>
                    <dl class="af-v2-facts">
                        <div>
                            <dt>{move || tt(context, "User ID")}</dt>
                            <dd class="af-us-num">
                                {move || selected.with(|v| text(v, "id"))}
                            </dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Created")}</dt>
                            <dd>
                                {move || {
                                    selected.with(|v| {
                                        format_created_value(
                                            context,
                                            &text(v, "created"),
                                            CreatedFormatStyle::DrawerTimestamp,
                                        )
                                    })
                                }}
                            </dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Users.signIn")}</dt>
                            <dd>{move || selected.with(|v| tt(context, &text(v, "oauth")))}</dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Users.twoFactor")}</dt>
                            <dd>{move || selected.with(|v| tt(context, &text(v, "two_factor")))}</dd>
                        </div>
                    </dl>
                </div>

                <Show when=move || !self_selected.get()>
                    <div class="af-v2-sheet-section">
                        <h4>{move || tt(context, "Users.removeAccess")}</h4>
                        <p>{move || tt(context, "Users.removeAccessBody")}</p>
                        <div class="af-v2-sheet-actions">
                            <button
                                type="button"
                                class="af-v2-btn"
                                data-tone="danger"
                                disabled=move || {
                                    busy.get() || last_admin.get() || !can_write_users.get()
                                }
                                title=move || {
                                    if last_admin.get() {
                                        tt(context, "Keep at least one administrator")
                                    } else {
                                        users_block_reason(context, true)
                                            .unwrap_or_default()
                                    }
                                }
                                on:click=move |_| remove.set(true)
                            >
                                <Icon name=IconName::Trash2 />
                                <span>{move || tt(context, "Delete User")}</span>
                            </button>
                        </div>
                    </div>
                </Show>

                <p class="af-v2-sheet-note">
                    {move || {
                        tt(
                            context,
                            "Password resets and account locking are not exposed by this server. Users can change their own password under Profile & Security.",
                        )
                    }}
                </p>
            </div>
        </Drawer>

        <ConfirmDialog
            open=remove
            title="Permanently delete this user?"
            confirm_label="Delete User"
            danger=true
            message=Signal::derive(move || {
                selected.with(|value| delete_confirm_message(context, value))
            })
            busy
            on_confirm=delete
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// B123.3 (r10): hyphenated words are their own unbreakable segments; other text is merged as is.
    #[test]
    fn hyphenated_words_are_kept_whole() {
        let seg = |t: &str| hyphenated_word_segments(t);
        assert_eq!(
            seg("2 accounts without two-factor"),
            vec![
                ("2 accounts without ".to_string(), false),
                ("two-factor".to_string(), true),
            ]
        );
        assert_eq!(
            seg("1 Konto ohne Zwei-Faktor aktiv"),
            vec![
                ("1 Konto ohne ".to_string(), false),
                ("Zwei-Faktor".to_string(), true),
                (" aktiv".to_string(), false),
            ]
        );
        assert_eq!(
            seg("2 comptes sans double facteur"),
            vec![("2 comptes sans double facteur".to_string(), false)]
        );
        assert_eq!(seg("a - b -x y-"), vec![("a - b -x y-".to_string(), false)]);
        assert_eq!(
            seg("2 个未启用双重验证的账户"),
            vec![("2 个未启用双重验证的账户".to_string(), false)]
        );
        let all = seg("x two-factor, y-z");
        assert_eq!(
            all.iter().map(|(p, _)| p.as_str()).collect::<String>(),
            "x two-factor, y-z"
        );
        assert_eq!(all.iter().filter(|(_, k)| *k).count(), 2);
        assert!(seg("").is_empty());
    }

    #[test]
    fn typed_users_keep_extra_fields_and_authentication_indicators() {
        let user = User {
            id: 42,
            username: "alice".into(),
            role: "admin".into(),
            is_oauth: true,
            totp_enabled: true,
            ..Default::default()
        };
        let mut value = serde_json::to_value(user).unwrap();
        value["created_at"] = json!("2026-11-16");
        value["future_field"] = json!(true);
        let row = user_row(value);
        assert_eq!(row["id"], 42);
        assert_eq!(row["role"], "admin");
        assert_eq!(row["two_factor"], "Enabled");
        assert_eq!(row["two_factor_tone"], "ok");
        assert_eq!(row["oauth"], "OAuth");
        assert_eq!(row["created"], "2026-11-16");
        assert_eq!(row["future_field"], true);
    }

    #[test]
    fn legacy_user_shapes_retain_numeric_totp_and_google_identity() {
        let row = user_row(
            json!({"id":7,"username":"legacy","role":"user","totp_enabled":1,"google_id":"provider-id"}),
        );
        assert_eq!(row["two_factor"], "Enabled");
        assert_eq!(row["two_factor_tone"], "ok");
        assert_eq!(row["oauth"], "OAuth");
        assert_eq!(row["created"], "Not reported");
        assert_eq!(row["username"], "legacy");
        let off = user_row(json!({"id":8}));
        assert_eq!(off["oauth"], "Local");
        assert_eq!(off["two_factor"], "Off");
        assert_eq!(off["two_factor_tone"], "faint");
    }

    #[test]
    fn final_administrator_guard_distinguishes_regular_users() {
        let admin = json!({"id":1,"role":"admin"});
        let user = json!({"id":2,"role":"user"});
        assert!(last_administrator(&admin, &[admin.clone(), user.clone()]));
        assert!(!last_administrator(&user, &[admin.clone(), user.clone()]));
        assert!(!last_administrator(
            &admin,
            &[admin.clone(), json!({"id":3,"role":"admin"})]
        ));
    }

    #[test]
    fn self_edit_protection_compares_local_operator_only_against_local_users() {
        let local_admin = json!({"id": 1, "username": "admin", "role": "admin"});
        let same_id_row = json!({"id": 1, "username": "other", "role": "admin"});
        let same_name_row = json!({"id": 9, "username": "admin", "role": "admin"});
        let other_row = json!({"id": 2, "username": "bob", "role": "user"});

        assert!(is_self_selected_user(
            false,
            Some(&local_admin),
            &same_id_row
        ));
        assert!(is_self_selected_user(
            false,
            Some(&local_admin),
            &same_name_row
        ));
        assert!(!is_self_selected_user(
            false,
            Some(&local_admin),
            &other_row
        ));
        assert!(!is_self_selected_user(
            false,
            Some(&local_admin),
            &Value::Null
        ));

        // Remote user rows belong to the peer's database; never match Server A's local operator.
        assert!(!is_self_selected_user(
            true,
            Some(&local_admin),
            &same_id_row
        ));
        assert!(!is_self_selected_user(
            true,
            Some(&local_admin),
            &same_name_row
        ));
        assert!(!is_self_selected_user(
            true,
            Some(&local_admin),
            &local_admin
        ));
    }

    #[test]
    fn directory_stats_aggregate_roles_two_factor_signin_and_newest() {
        let rows = vec![
            json!({"id": 1, "username": "alex", "role": "admin", "totp_enabled": true, "is_oauth": false, "created_at": "2026-08-05T10:00:00Z"}),
            json!({"id": 2, "username": "maya", "role": "admin", "totp_enabled": true, "is_oauth": true, "created_at": "2026-08-27T10:00:00Z"}),
            json!({"id": 3, "username": "sam", "role": "user", "totp_enabled": true, "is_oauth": false, "created_at": "2026-09-20T10:00:00Z"}),
            json!({"id": 4, "username": "jordan", "role": "user", "totp_enabled": false, "google_id": "g-4", "created_at": "2026-10-12T10:00:00Z"}),
            json!({"id": 5, "username": "elena", "role": "user", "totp_enabled": true, "is_oauth": false, "created_at": "2026-11-02T10:00:00Z"}),
            json!({"id": 6, "username": "devon", "role": "user", "totp_enabled": false, "is_oauth": false, "created_at": "2026-11-19T10:00:00Z"}),
        ];
        let stats = summarize_users(&rows);
        assert_eq!(stats.total, 6);
        assert_eq!(stats.admins, 2);
        assert_eq!(stats.standard_users, 4);
        assert_eq!(stats.two_factor_enabled, 4);
        assert_eq!(stats.two_factor_disabled, 2);
        assert!((stats.two_factor_pct - 66.666_666_666_666_67).abs() < 1e-6);
        assert_eq!(stats.local_count, 4);
        assert_eq!(stats.oauth_count, 2);
        let newest = stats.newest.expect("newest account");
        assert_eq!(newest.username, "devon");
        let created = newest.created.expect("timestamp");
        assert!(!created.date_only);
        assert_eq!(
            format_created_ms(created, CreatedFormatStyle::TileDate, "en").as_deref(),
            Some("2026-11-19")
        );
        assert_eq!(
            format_created_ms(created, CreatedFormatStyle::GridDate, "en").as_deref(),
            Some("2026-11-19")
        );
        assert_eq!(
            format_created_ms(created, CreatedFormatStyle::DrawerTimestamp, "en").as_deref(),
            Some("2026-11-19 10:00 UTC")
        );
    }

    #[test]
    fn directory_stats_handle_empty_and_dateless_records() {
        let empty = summarize_users(&[]);
        assert_eq!(empty.total, 0);
        assert_eq!(empty.two_factor_pct, 0.0);
        assert!(empty.newest.is_none());

        let dateless = summarize_users(&[
            json!({"id": 2, "username": "beta", "role": "user"}),
            json!({"id": 9, "username": "omega", "role": "admin", "totp_enabled": true}),
        ]);
        assert_eq!(dateless.total, 2);
        assert_eq!(dateless.admins, 1);
        assert_eq!(dateless.standard_users, 1);
        let newest = dateless.newest.expect("fallback by highest id");
        assert_eq!(newest.username, "omega");
        assert!(newest.created.is_none());

        let date_only = summarize_users(&[
            json!({"id": 1, "username": "first", "created_at": "2026-01-10"}),
            json!({"id": 2, "username": "second", "created_at": "2026-11-16"}),
        ]);
        let newest_date_only = date_only.newest.expect("date-only newest");
        assert_eq!(newest_date_only.username, "second");
        let created = newest_date_only.created.expect("parsed date-only");
        assert!(created.date_only);
        assert_eq!(
            format_created_ms(created, CreatedFormatStyle::TileDate, "en").as_deref(),
            Some("2026-11-16")
        );
        assert_eq!(
            format_created_ms(created, CreatedFormatStyle::GridDate, "en").as_deref(),
            Some("2026-11-16")
        );
        assert_eq!(
            format_created_ms(created, CreatedFormatStyle::DrawerTimestamp, "en").as_deref(),
            Some("2026-11-16")
        );
    }

    #[test]
    fn created_parser_distinguishes_date_only_from_full_timestamps() {
        let date_only = parse_created_timestamp("2026-08-05").expect("date-only");
        assert!(date_only.date_only);
        assert_eq!(
            format_created_ms(date_only, CreatedFormatStyle::GridDate, "en").as_deref(),
            Some("2026-08-05")
        );
        assert_eq!(
            format_created_ms(date_only, CreatedFormatStyle::DrawerTimestamp, "en").as_deref(),
            Some("2026-08-05")
        );

        let full = parse_created_timestamp("2026-08-05T18:28:00Z").expect("full timestamp");
        assert!(!full.date_only);
        assert_eq!(
            format_created_ms(full, CreatedFormatStyle::GridDate, "en").as_deref(),
            Some("2026-08-05")
        );
        assert_eq!(
            format_created_ms(full, CreatedFormatStyle::DrawerTimestamp, "en").as_deref(),
            Some("2026-08-05 18:28 UTC")
        );

        assert!(parse_created_timestamp("").is_none());
        assert!(parse_created_timestamp("Not reported").is_none());
        assert!(parse_created_timestamp("not-a-date").is_none());
    }

    #[test]
    fn delete_confirm_spec_names_account_with_and_without_email() {
        assert_eq!(
            delete_confirm_spec(&json!({"username": "sam", "email": "sam@example.com"})),
            DeleteConfirmSpec::AccountWithEmail {
                username: "sam".into(),
                email: "sam@example.com".into(),
            }
        );
        assert_eq!(
            delete_confirm_spec(&json!({"username": "sam", "email": "   "})),
            DeleteConfirmSpec::AccountNameOnly("sam".into())
        );
        assert_eq!(
            delete_confirm_spec(&json!({"username": "", "email": "sam@example.com"})),
            DeleteConfirmSpec::AccountNameOnly("sam@example.com".into())
        );
        assert_eq!(
            delete_confirm_spec(&Value::Null),
            DeleteConfirmSpec::Fallback
        );
    }

    #[test]
    fn avatar_helpers_derive_initials_and_validate_urls() {
        assert_eq!(user_avatar_initial("sam", "sam@example.com"), "S");
        assert_eq!(user_avatar_initial("  ", "alex@example.com"), "A");
        assert_eq!(user_avatar_initial("", ""), "?");
        assert_eq!(
            safe_avatar_url("https://cdn.example.com/a.png"),
            Some("https://cdn.example.com/a.png")
        );
        assert_eq!(
            safe_avatar_url("  https://cdn.example.com/a.png  "),
            Some("https://cdn.example.com/a.png")
        );
        assert_eq!(
            safe_avatar_url("/api/v1/avatar/1"),
            Some("/api/v1/avatar/1")
        );
        assert_eq!(safe_avatar_url("http://cdn.example.com/a.png"), None);
        assert_eq!(safe_avatar_url("HTTP://cdn.example.com/a.png"), None);
        assert_eq!(safe_avatar_url("https://"), None);
        assert_eq!(safe_avatar_url("//evil.example/a.png"), None);
        assert_eq!(safe_avatar_url("/\\evil.example/a.png"), None);
        assert_eq!(safe_avatar_url("javascript:alert(1)"), None);
        assert_eq!(safe_avatar_url("data:image/svg+xml,<svg/>"), None);
        assert_eq!(safe_avatar_url("   "), None);
    }

    #[test]
    fn users_no_match_state_names_accounts_with_icon_and_hint() {
        let spec = users_no_match();
        assert_eq!(spec.title, "Users.noMatchTitle");
        assert_eq!(spec.hint, "Users.noMatchHint");
        assert_eq!(spec.icon, Some(IconName::Users));
    }

    #[test]
    fn users_forbidden_copy_applies_only_to_reachable_peers_without_read() {
        for health in [ActivePeerHealth::Healthy, ActivePeerHealth::Limited] {
            assert!(should_use_users_forbidden_copy(Some(health), false));
            assert!(!should_use_users_forbidden_copy(Some(health), true));
        }
        for health in [
            ActivePeerHealth::Unreachable,
            ActivePeerHealth::Revoked,
            ActivePeerHealth::Incompatible,
            ActivePeerHealth::NoGrant,
        ] {
            assert!(!should_use_users_forbidden_copy(Some(health), false));
        }
        assert!(!should_use_users_forbidden_copy(None, false));
    }

    #[test]
    fn role_catalog_key_maps_known_roles_and_preserves_unknown() {
        assert_eq!(role_catalog_key("admin"), "Administrator");
        assert_eq!(role_catalog_key("user"), "User");
        assert_eq!(role_catalog_key("auditor"), "auditor");
    }

    #[test]
    fn user_row_maps_created_sort_and_sorts_mixed_dates_chronologically() {
        let mut rows = vec![
            (
                user_row(json!({"id": 1, "username": "nov19", "created_at": "2026-11-19"})),
                "Nov 19, 2026",
            ),
            (
                user_row(json!({"id": 2, "username": "missing"})),
                "Not reported",
            ),
            (
                user_row(json!({"id": 3, "username": "aug_full", "created_at": "2026-08-05T10:00:00Z"})),
                "Aug 5, 2026",
            ),
            (
                user_row(json!({"id": 4, "username": "aug_date", "created_at": "2026-08-05"})),
                "Aug 5, 2026",
            ),
            (
                user_row(json!({"id": 5, "username": "dec_prev", "created_at": "2025-12-01T23:59:59Z"})),
                "Dec 1, 2025",
            ),
            (
                user_row(json!({"id": 6, "username": "nov2", "created_at": "2026-11-02T08:00:00Z"})),
                "Nov 2, 2026",
            ),
            (
                user_row(json!({"id": 7, "username": "aug_offset", "created_at": "2026-08-05T11:30:00+02:00"})),
                "Aug 5, 2026",
            ),
        ]
        .into_iter()
        .map(|(mut row, label)| {
            row["created_label"] = json!(label);
            row
        })
        .collect::<Vec<_>>();

        // Verify raw created value stays intact for the drawer while created_sort is canonical UTC.
        assert_eq!(rows[0]["created"], "2026-11-19");
        assert_eq!(rows[0]["created_sort"], "2026-11-19T00:00:00.000Z");
        assert_eq!(rows[1]["created"], "Not reported");
        assert_eq!(rows[1]["created_sort"], "");
        assert_eq!(rows[6]["created_sort"], "2026-08-05T09:30:00.000Z");

        let column = GridColumn::new("created_label", "Created").sort_by("created_sort");
        rows.sort_by(|a, b| {
            af_web_ui::compare_grid_rows(a, b, "created_label", Some(&column), false)
        });
        let asc_names = rows
            .iter()
            .map(|r| r["username"].as_str().unwrap_or_default())
            .collect::<Vec<_>>();
        assert_eq!(
            asc_names,
            vec![
                "dec_prev",
                "aug_date",
                "aug_offset",
                "aug_full",
                "nov2",
                "nov19",
                "missing",
            ]
        );

        rows.sort_by(|a, b| {
            af_web_ui::compare_grid_rows(a, b, "created_label", Some(&column), true)
        });
        let desc_names = rows
            .iter()
            .map(|r| r["username"].as_str().unwrap_or_default())
            .collect::<Vec<_>>();
        assert_eq!(
            desc_names,
            vec![
                "nov19",
                "nov2",
                "aug_full",
                "aug_offset",
                "aug_date",
                "dec_prev",
                "missing",
            ]
        );
    }

    #[test]
    fn created_date_formatter_builds_one_grid_formatter_for_mixed_values() {
        let mut formatter = CreatedDateFormatter::new("en", CreatedFormatStyle::GridDate);
        assert_eq!(formatter.format_raw("", "Not reported"), "Not reported");
        assert_eq!(
            formatter.format_raw("Not reported", "Not reported"),
            "Not reported"
        );
        assert_eq!(
            formatter.format_raw("not-a-date", "Not reported"),
            "not-a-date"
        );
        assert_eq!(formatter.built, 0);

        // Full timestamps, offsets and date-only values across years share one formatter.
        for (raw, expected) in [
            ("2026-08-05T10:00:00Z", "2026-08-05"),
            ("2026-11-19", "2026-11-19"),
            ("2025-12-01T23:59:59Z", "2025-12-01"),
            ("2026-11-02", "2026-11-02"),
            ("2026-08-05T11:30:00+02:00", "2026-08-05"),
        ] {
            assert_eq!(formatter.format_raw(raw, "Not reported"), expected);
        }
        assert_eq!(formatter.built, 1);

        // The drawer only adds a time variant for values that carry a time.
        let mut drawer = CreatedDateFormatter::new("en", CreatedFormatStyle::DrawerTimestamp);
        assert_eq!(
            drawer.format_raw("2026-08-05", "Not reported"),
            "2026-08-05"
        );
        assert_eq!(
            drawer.format_raw("2026-08-06", "Not reported"),
            "2026-08-06"
        );
        assert_eq!(drawer.built, 1);
        assert_eq!(
            drawer.format_raw("2026-08-05T18:28:00Z", "Not reported"),
            "2026-08-05 18:28 UTC"
        );
        assert_eq!(drawer.built, 2);
    }

    #[test]
    fn users_note_joins_sentences_without_stray_space_after_cjk_stop() {
        let provision_key = "New users are provisioned through the configured sign-in provider. This server has no local account creation, password reset, or account locking API.";
        for locale in ["en", "de", "dk", "es", "fr", "zh"] {
            let first = af_web_core::i18n::translate(locale, provision_key);
            let second = af_web_core::i18n::translate(locale, "Users.rolesNote");
            let joined = users_note_text(&first, &second);
            if locale == "zh" {
                assert!(!joined.contains("。 "), "zh note has stray space: {joined}");
                assert_eq!(joined, format!("{first}{second}"));
            } else {
                assert_eq!(joined, format!("{first} {second}"));
            }
        }
    }
}
