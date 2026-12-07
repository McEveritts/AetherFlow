//! Tab translations and canonical, reactively localized UI components.
#[cfg(test)]
mod catalog_tests;
use crate::state::{app, AppContext};
use leptos::prelude::*;

/// Locale for pure formatters, including notification after a lazy catalog load.
pub fn locale(context: AppContext) -> String {
    context.catalog_revision.track();
    context.locale.get()
}

pub fn tt(context: AppContext, key: &str) -> String {
    context.t(key)
}

pub fn tt_with(context: AppContext, key: &str, params: &[(&str, &str)]) -> String {
    context.t_with(key, params)
}

/// A machine timestamp in the viewer's language and time zone. Text that is
/// not a timestamp is returned unchanged, so this is safe on mixed values.
pub fn fmt_time(context: AppContext, raw: &str) -> String {
    af_web_core::format::humanize_value(raw, &locale(context))
}

/// Like [`fmt_time`], omitting the calendar date for timestamps on the viewer's
/// current local day.
pub fn fmt_time_smart(context: AppContext, raw: &str) -> String {
    af_web_core::format::format_timestamp_smart(raw, &locale(context))
        .unwrap_or_else(|| raw.to_owned())
}

/// A byte count in binary units (`1.2 GiB`).
pub fn fmt_bytes(context: AppContext, bytes: f64) -> String {
    af_web_core::format::format_bytes(bytes, &locale(context))
}

/// A machine identifier as words: `PENDING_APPROVAL` reads `Pending approval`.
pub fn fmt_label(raw: &str) -> String {
    af_web_core::format::humanize_identifier(raw)
}

/// The value, or an em dash when there is nothing to show.
pub fn fmt_or_dash(raw: &str) -> String {
    af_web_core::format::or_empty_mark(raw)
}

/// Group digits of a non-negative integer for a specific locale (`1,284` in
/// `en`/`zh`, `1.284` in `de`/`dk`/`es`, `1\u{202f}284` in `fr`).
pub fn format_count_for_locale(n: u64, locale: &str) -> String {
    let digits = n.to_string();
    if digits.len() <= 3 {
        return digits;
    }
    let primary = locale
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let sep = match primary.as_str() {
        "de" | "dk" | "da" | "es" => ".",
        "fr" => "\u{202f}",
        _ => ",",
    };
    let len = digits.len();
    let first_group = match len % 3 {
        0 => 3,
        rem => rem,
    };
    let mut out = String::with_capacity(len + ((len - 1) / 3) * sep.len());
    out.push_str(&digits[..first_group]);
    let mut offset = first_group;
    while offset < len {
        out.push_str(sep);
        out.push_str(&digits[offset..offset + 3]);
        offset += 3;
    }
    out
}

/// Format a non-negative count or exact byte integer with digit grouping for
/// the active locale. Tracks the active `AppContext` locale when called inside
/// a reactive scope, and falls back to `"en"` outside one.
pub fn format_count(n: u64) -> String {
    let active_locale = use_context::<AppContext>()
        .map(locale)
        .unwrap_or_else(|| "en".to_owned());
    format_count_for_locale(n, &active_locale)
}

pub use af_web_ui::{
    ActionMenu, Badge, DataGrid, Drawer, EmptyState, Modal, SearchInput, Section, TabPanel, TabsBar,
};

/// Splits a localized template into `(text, is_mono)` segments so prose stays in the UI font
/// while only interpolated code/path/interface tokens render in `.af-v2-mono`.
pub fn split_template_with_mono(
    template: &str,
    mono_values: &[(&str, &str)],
) -> Vec<(String, bool)> {
    let mut segments = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        let mut earliest: Option<(usize, usize, &str)> = None;
        for (key, value) in mono_values {
            let needle = format!("{{{key}}}");
            if let Some(pos) = rest.find(&needle) {
                if earliest.is_none_or(|(best_pos, _, _)| pos < best_pos) {
                    earliest = Some((pos, needle.len(), *value));
                }
            }
        }
        match earliest {
            Some((pos, needle_len, value)) => {
                if pos > 0 {
                    segments.push((rest[..pos].to_string(), false));
                }
                segments.push((value.to_string(), true));
                rest = &rest[pos + needle_len..];
            }
            None => {
                segments.push((rest.to_string(), false));
                break;
            }
        }
    }
    segments
}

/// Renders a template with `.af-v2-mono` spans on interpolated values only.
pub fn render_template_with_mono(template: &str, mono_values: &[(&str, &str)]) -> impl IntoView {
    split_template_with_mono(template, mono_values)
        .into_iter()
        .map(|(text, is_mono)| {
            if is_mono {
                view! { <span class="af-v2-mono">{text}</span> }.into_any()
            } else {
                text.into_any()
            }
        })
        .collect_view()
}

fn is_ident_boundary_char(ch: Option<char>) -> bool {
    !ch.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Splits an already-translated string around whole identifier tokens (e.g. `wg0`, `afpeer0`)
/// so prose stays in the UI font while interface identifiers render in `.af-v2-mono`.
pub fn split_text_with_mono_tokens(text: &str, tokens: &[&str]) -> Vec<(String, bool)> {
    let mut segments = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut earliest: Option<(usize, &str)> = None;
        for &token in tokens {
            if token.is_empty() {
                continue;
            }
            let mut from = 0usize;
            while let Some(rel) = rest[from..].find(token) {
                let pos = from + rel;
                let end = pos + token.len();
                if is_ident_boundary_char(rest[..pos].chars().next_back())
                    && is_ident_boundary_char(rest[end..].chars().next())
                {
                    if earliest.is_none_or(|(best, _)| pos < best) {
                        earliest = Some((pos, token));
                    }
                    break;
                }
                from = pos + token.chars().next().map_or(1, char::len_utf8);
            }
        }
        match earliest {
            Some((pos, token)) => {
                if pos > 0 {
                    segments.push((rest[..pos].to_string(), false));
                }
                segments.push((token.to_string(), true));
                rest = &rest[pos + token.len()..];
            }
            None => {
                segments.push((rest.to_string(), false));
                break;
            }
        }
    }
    segments
}

/// Renders plain translated prose with whole interface tokens isolated in `.af-v2-mono`.
pub fn render_text_with_mono_tokens(text: &str, tokens: &[&str]) -> impl IntoView {
    split_text_with_mono_tokens(text, tokens)
        .into_iter()
        .map(|(seg, is_mono)| {
            if is_mono {
                view! { <span class="af-v2-mono">{seg}</span> }.into_any()
            } else {
                seg.into_any()
            }
        })
        .collect_view()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedServer {
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub server_epoch: u64,
}

impl CapturedServer {
    pub fn current(context: AppContext) -> Self {
        Self {
            server_id: context.active_server_id.get_untracked(),
            server_name: context.active_server_name_untracked(),
            server_epoch: context.server_epoch.get_untracked(),
        }
    }

    pub fn still_matches(&self, context: AppContext) -> bool {
        context.server_epoch.try_get_untracked() == Some(self.server_epoch)
            && context.active_server_id.try_get_untracked() == Some(self.server_id.clone())
    }
}

/// Captures the active server when `open` transitions to `true` and automatically
/// closes the dialog if the active server changes before confirmation completes.
pub fn guard_modal_server_switch(open: RwSignal<bool>) -> RwSignal<Option<CapturedServer>> {
    let context = app();
    let captured = RwSignal::new(None::<CapturedServer>);
    Effect::new(move |_| {
        if open.get() {
            if captured.with_untracked(Option::is_none) {
                captured.set(Some(CapturedServer::current(context)));
            }
        } else {
            captured.set(None);
        }
    });
    Effect::new(move |_| {
        let current_epoch = context.server_epoch.get();
        let current_id = context.active_server_id.get();
        if open.get_untracked() {
            let stale = captured.with_untracked(|entry| {
                entry.as_ref().is_some_and(|saved| {
                    saved.server_epoch != current_epoch || saved.server_id != current_id
                })
            });
            if stale {
                open.set(false);
                captured.set(None);
            }
        }
    });
    captured
}

pub fn confirm_dialog_title(context: AppContext, title: &str, server_name: Option<&str>) -> String {
    let localized = tt(context, title);
    match server_name {
        Some(server) if !server.trim().is_empty() => tt_with(
            context,
            "PeerSwitch.confirmTitleOnServer",
            &[("title", &localized), ("server", server)],
        ),
        _ => localized,
    }
}

/// D55 (r11): the sub-line of a stat tile whose value failed to load (the tile shows "—"). A muted, real-text
/// "Unavailable" (`Common.statUnavailable`) is laid over an invisible, `aria-hidden` copy of the tile's loaded
/// sub-line (`children`: the `.af-v2-stat-reserve` meter / sub-line copies), both in one grid cell, so the
/// tile says what the dash means and keeps exactly the height it has when loaded (no jump on retry).
/// Styled by `.af-v2-stat-unavailable` in the Admin-only B1 section.
#[component]
pub fn StatUnavailable(children: Children) -> impl IntoView {
    let context = app();
    view! {
        <div class="af-v2-stat-unavailable">
            <div class="af-v2-stat-sub">{move || tt(context, "Common.statUnavailable")}</div>
            <div class="af-v2-stat-reserve-stack" aria-hidden="true">
                {children()}
            </div>
        </div>
    }
}

/// Destructive confirmation dialog aware of the active remote server:
/// includes the target server name in the heading and callout, and closes / blocks
/// confirmation if the active server changes while the dialog is open.
#[component]
pub fn ConfirmDialog(
    open: RwSignal<bool>,
    #[prop(into)] title: TextProp,
    #[prop(into)] message: TextProp,
    #[prop(optional, into)] confirm_label: Option<TextProp>,
    #[prop(optional, into)] busy: Signal<bool>,
    #[prop(optional)] danger: bool,
    on_confirm: Callback<()>,
) -> impl IntoView {
    let context = app();
    let captured = guard_modal_server_switch(open);
    let modal_title = Signal::derive(move || {
        let raw = title.get();
        let server_name = captured
            .get()
            .and_then(|c| c.server_name)
            .or_else(|| context.active_server_name());
        confirm_dialog_title(context, &raw, server_name.as_deref())
    });
    let confirm_text = Signal::derive(move || {
        confirm_label
            .as_ref()
            .map(|label| tt(context, &label.get()))
            .unwrap_or_else(|| tt(context, "Confirm"))
    });
    view! {
        <Modal open title=modal_title>
            {move || {
                captured
                    .get()
                    .and_then(|c| c.server_name)
                    .or_else(|| context.active_server_name())
                    .map(|server_name| {
                        let accent = context.active_server_accent();
                        let banner_class = accent
                            .map(|a| format!("mb-4 border-l-2 pl-3 py-1 text-xs font-medium flex items-center gap-2 {} {}", a.bar_class, a.text_class))
                            .unwrap_or_else(|| "mb-4 border-l-2 border-amber-400 pl-3 py-1 text-xs font-medium text-amber-200 flex items-center gap-2".into());
                        let dot_class = accent
                            .map(|a| format!("w-2 h-2 rounded-full shrink-0 {}", a.dot_class))
                            .unwrap_or_else(|| "w-2 h-2 rounded-full shrink-0 bg-amber-400".into());
                        view! {
                            <p
                                data-testid="confirm-target-server"
                                class=banner_class
                            >
                                <span class=dot_class aria-hidden="true"></span>
                                <span>
                                    {tt_with(
                                        context,
                                        "PeerSwitch.confirmTargetServer",
                                        &[("server", &server_name)],
                                    )}
                                </span>
                            </p>
                        }
                    })
            }}
            <p class="text-slate-300 text-sm mb-6">{move || tt(context, &message.get())}</p>
            <div class="af-actions af-actions-end">
                <button
                    type="button"
                    class="af-btn"
                    // Unstyled on v1 pages (no v1 rule reads `data-variant`); inside
                    // `[data-ui="v2"]` it selects the one filled-ghost skin shared with
                    // every other v2 Cancel.
                    data-variant="ghost"
                    data-af-autofocus="true"
                    disabled=move || busy.get()
                    on:click=move |_| open.set(false)
                >
                    {move || tt(context, "Cancel")}
                </button>
                <button
                    type="button"
                    class=if danger {
                        "af-btn"
                    } else {
                        "af-btn-primary"
                    }
                    data-tone=danger.then_some("danger")
                    data-confirm=danger.then_some("true")
                    disabled=move || busy.get()
                    on:click=move |_| {
                        let valid = captured
                            .get_untracked()
                            .is_some_and(|saved| saved.still_matches(context));
                        if !valid {
                            open.set(false);
                            context.toast("PeerSwitch.staleConfirmBlocked", true);
                            return;
                        }
                        on_confirm.run(());
                    }
                >
                    {move || confirm_text.get()}
                </button>
            </div>
        </Modal>
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn named_tab_templates_interpolate_and_follow_locale_changes() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            let versions = Memo::new(move |_| {
                tt_with(
                    context,
                    "Current version: {current} · Latest: {latest}",
                    &[("current", "v1"), ("latest", "v2")],
                )
            });
            let used = Memo::new(move |_| tt_with(context, "{pct}% used", &[("pct", "25.0")]));
            for (locale, version, quota) in [
                ("en", "Current version: v1 · Latest: v2", "25.0% used"),
                ("de", "Aktuelle Version: v1 · Neueste: v2", "25.0 % belegt"),
                ("dk", "Nuværende version: v1 · Seneste: v2", "25.0 % brugt"),
                ("es", "Versión actual: v1 · Última: v2", "25.0% usado"),
                (
                    "fr",
                    "Version actuelle : v1 · Dernière version : v2",
                    "25.0 % utilisés",
                ),
                ("zh", "当前版本：v1 · 最新版本：v2", "已用 25.0%"),
            ] {
                context.locale.set(locale.into());
                assert_eq!(versions.get(), version, "{locale}");
                assert_eq!(used.get(), quota, "{locale}");
            }
        });
    }

    #[test]
    fn translations_and_parameters_follow_the_live_context_locale() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            let refresh = Memo::new(move |_| tt(context, "Common.refresh"));
            let transfers =
                Memo::new(move |_| tt_with(context, "McBrowser.transfers", &[("count", "3")]));
            for (locale, label, count) in [
                ("en", "Refresh", "Transfers (3)"),
                ("de", "Aktualisieren", "Übertragungen (3)"),
                ("dk", "Opdater", "Overførsler (3)"),
                ("es", "Actualizar", "Transferencias (3)"),
                ("fr", "Actualiser", "Transferts (3)"),
                ("zh", "刷新", "传输（3）"),
            ] {
                context.locale.set(locale.into());
                assert_eq!(refresh.get(), label, "{locale}");
                assert_eq!(transfers.get(), count, "{locale}");
            }
        });
    }

    #[test]
    fn cluster_peer_translations_replace_legacy_coordinator_wording_across_locales() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            let heading = Memo::new(move |_| tt(context, "Tabs.clusterHeading"));
            let summary = Memo::new(move |_| {
                tt_with(
                    context,
                    "Cluster.peersSummary",
                    &[("total", "2"), ("healthy", "1"), ("protocol", "1")],
                )
            });
            for (locale, expected_heading) in [
                ("en", "Cluster"),
                ("de", "Cluster"),
                ("dk", "Klynge"),
                ("es", "Clúster"),
                ("fr", "Cluster"),
                ("zh", "集群"),
            ] {
                context.locale.set(locale.into());
                assert_eq!(heading.get(), expected_heading, "{locale}");
                let rendered = summary.get();
                assert!(
                    rendered.contains('2') && rendered.contains('1'),
                    "{locale}: {rendered}"
                );
                assert_ne!(rendered, "Cluster.peersSummary", "{locale}");
            }
            for retired in [
                "AetherFlow coordinator",
                "Cluster.coordinatorView",
                "Cluster.nodesSummary",
                "Enroll Worker Node",
                "Remove this worker node?",
            ] {
                for locale in ["en", "de"] {
                    assert_eq!(
                        af_web_core::i18n::translate(locale, retired),
                        retired,
                        "retired legacy cluster key still present ({locale}): {retired}"
                    );
                }
            }
        });
    }

    #[test]
    fn confirm_dialog_title_names_remote_server_and_peer_switch_catalog_translates() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            assert_eq!(
                confirm_dialog_title(context, "Delete", None),
                tt(context, "Delete")
            );
            assert_eq!(
                confirm_dialog_title(context, "Delete", Some("Beta Media")),
                "Delete — Beta Media"
            );
            for locale in ["en", "de", "dk", "es", "fr", "zh"] {
                context.locale.set(locale.into());
                let title = confirm_dialog_title(context, "Delete", Some("Beta Media"));
                assert!(title.contains("Beta Media"), "{locale}: {title}");
                let banner = tt_with(
                    context,
                    "PeerSwitch.managingBanner",
                    &[("server", "Beta Media")],
                );
                assert!(banner.contains("Beta Media"), "{locale}: {banner}");
                assert_ne!(banner, "PeerSwitch.managingBanner", "{locale}");
            }
        });
    }

    #[test]
    fn format_count_groups_digits_across_all_locales() {
        let cases: &[(&str, &[(u64, &str)])] = &[
            (
                "en",
                &[
                    (0, "0"),
                    (999, "999"),
                    (1000, "1,000"),
                    (1284, "1,284"),
                    (1_000_000, "1,000,000"),
                    (2_199_023_255_552, "2,199,023,255,552"),
                ],
            ),
            (
                "zh",
                &[
                    (0, "0"),
                    (999, "999"),
                    (1000, "1,000"),
                    (2_199_023_255_552, "2,199,023,255,552"),
                ],
            ),
            (
                "de",
                &[
                    (0, "0"),
                    (999, "999"),
                    (1000, "1.000"),
                    (2_199_023_255_552, "2.199.023.255.552"),
                ],
            ),
            (
                "dk",
                &[
                    (0, "0"),
                    (999, "999"),
                    (1000, "1.000"),
                    (2_199_023_255_552, "2.199.023.255.552"),
                ],
            ),
            (
                "es",
                &[
                    (0, "0"),
                    (999, "999"),
                    (1000, "1.000"),
                    (2_199_023_255_552, "2.199.023.255.552"),
                ],
            ),
            (
                "fr",
                &[
                    (0, "0"),
                    (999, "999"),
                    (1000, "1\u{202f}000"),
                    (
                        2_199_023_255_552,
                        "2\u{202f}199\u{202f}023\u{202f}255\u{202f}552",
                    ),
                ],
            ),
        ];

        // Pure helper check
        for (loc, pairs) in cases {
            for &(n, expected) in *pairs {
                assert_eq!(format_count_for_locale(n, loc), expected, "{loc} {n}");
            }
        }

        // Fallback outside reactive AppContext defaults to English
        assert_eq!(format_count(2_199_023_255_552), "2,199,023,255,552");

        // Reactive AppContext locale tracking
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            provide_context(context);
            let grouped = Memo::new(|_| format_count(2_199_023_255_552));
            for (loc, pairs) in cases {
                context.locale.set((*loc).into());
                for &(n, expected) in *pairs {
                    assert_eq!(format_count(n), expected, "reactive {loc} {n}");
                }
                let expected_big = pairs
                    .iter()
                    .find(|(n, _)| *n == 2_199_023_255_552)
                    .unwrap()
                    .1;
                assert_eq!(grouped.get(), expected_big, "memo {loc}");
            }
        });
    }

    #[test]
    fn split_text_with_mono_tokens_isolates_whole_interface_identifiers_only() {
        assert_eq!(
            split_text_with_mono_tokens(
                "Removes peer from WireGuard (afpeer0) and wg0.",
                &["wg0", "afpeer0"],
            ),
            vec![
                ("Removes peer from WireGuard (".to_string(), false),
                ("afpeer0".to_string(), true),
                (") and ".to_string(), false),
                ("wg0".to_string(), true),
                (".".to_string(), false),
            ]
        );
        // Substrings inside larger identifiers stay untouched while a later exact token matches.
        assert_eq!(
            split_text_with_mono_tokens("my_wg0_alt bound on wg0", &["wg0", "afpeer0"]),
            vec![
                ("my_wg0_alt bound on ".to_string(), false),
                ("wg0".to_string(), true),
            ]
        );
    }
}
