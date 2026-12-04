//! Active playback summary and session cards (UI v2).
use super::*;

#[component]
pub(super) fn LiveSession(
    session: Memo<PlaybackSession>,
    raw_dashboard: RwSignal<Value>,
    servers: Signal<Vec<ProviderStatus>>,
    on_inspect: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let artwork_url = session_artwork_memo(context, session, servers);
    let artwork_failed = RwSignal::new(false);
    Effect::new(move |_| {
        reset_artwork_failure_on_url_change(artwork_url, artwork_failed);
    });
    let artwork_state = artwork_branch_state(artwork_url, artwork_failed);
    let artwork_view = build_artwork_branch(
        artwork_state,
        move |url| {
            view! {
                <img
                    src=url
                    alt=move || session.with(|s| display(context, &s.item_name))
                    class="w-full h-full object-cover"
                    on:error=move |_| artwork_failed.set(true)
                />
            }
            .into_any()
        },
        move || {
            view! {
                <span
                    role="img"
                    aria-label=move || {
                        let item_name = session.with(|s| display(context, &s.item_name));
                        tt_with(
                            context,
                            "Artwork unavailable for {item}",
                            &[("item", &item_name)],
                        )
                    }
                    class="af-st-poster-fallback"
                >
                    {move || {
                        let kind = session.with(|s| s.item_type.clone());
                        if kind.eq_ignore_ascii_case("Audio") {
                            tt(context, "Audio")
                        } else {
                            tt(context, "Media")
                        }
                    }}
                </span>
            }
            .into_any()
        },
    );
    let tile_class = move || {
        session.with(|s| {
            if s.state.trim().eq_ignore_ascii_case("paused") {
                "af-v2-panel af-session-card af-st-session af-session-paused"
            } else {
                "af-v2-panel af-session-card af-st-session"
            }
        })
    };
    let poster_class = move || {
        if session.with(session_has_video) {
            "af-v2-poster af-st-poster"
        } else {
            "af-v2-poster af-v2-poster--sq af-st-poster"
        }
    };
    view! {
        <article data-testid="live-session-card" class=tile_class>
            <div class="af-session-card-inner af-st-sess-inner">
                <div class="af-session-header af-st-sess-top">
                    <div class=poster_class>
                        {artwork_view}
                    </div>
                    <div class="af-st-sess-title min-w-0">
                        <h3
                            class="af-item-title af-st-sess-heading"
                            title=move || session.with(|s| s.item_name.trim().to_string())
                        >
                            {move || {
                                session.with(|s| {
                                    let base = display(context, &s.item_name);
                                    let year = s.production_year.trim();
                                    let show_year = !year.is_empty()
                                        && year != "0"
                                        && s.series_name.trim().is_empty()
                                        && !base.contains(year);
                                    view! {
                                        <span>{base}</span>
                                        {show_year.then(|| view! {
                                            <span class="af-st-sess-year tabular-nums">
                                                {" "}{year.to_string()}
                                            </span>
                                        })}
                                    }
                                })
                            }}
                        </h3>
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            session.with(|s| {
                                let media_parts = session_media_context_parts(&locale, s);
                                let media_type_raw = s.item_type.trim().to_string();
                                (!media_parts.is_empty()).then(|| view! {
                                    <div class="af-fact-dd af-st-sess-ep">
                                        <div class="af-fact-line">
                                            <span
                                                data-testid="session-media-type"
                                                data-media-type=media_type_raw
                                                class="af-fact-group"
                                            >
                                                {media_parts
                                                    .into_iter()
                                                    .map(|part| view! {
                                                        <span class="af-fact-token af-fact-token-wrap">
                                                            {part}
                                                        </span>
                                                    })
                                                    .collect_view()}
                                            </span>
                                        </div>
                                    </div>
                                })
                            })
                        }}
                        {move || {
                            session.with(|s| {
                                let raw_user = s.user_name.trim();
                                let user = if raw_user.is_empty() {
                                    tt(context, "Unrecorded")
                                } else {
                                    raw_user.to_string()
                                };
                                let initial = avatar_initial(raw_user);
                                let user_title = user.clone();
                                let origin_text = session_client_device_tokens(s).join(" · ");
                                let origin_title = origin_text.clone();
                                view! {
                                    <div class="af-st-sess-who">
                                        <span class="af-v2-avatar af-st-avatar" aria-hidden="true">
                                            {initial}
                                        </span>
                                        <span
                                            data-testid="session-user"
                                            class="af-st-sess-user"
                                            title=user_title
                                        >
                                            {user}
                                        </span>
                                        {(!origin_text.is_empty()).then(|| view! {
                                            <span class="af-st-sess-origin" title=origin_title>
                                                {origin_text}
                                            </span>
                                        })}
                                    </div>
                                }
                            })
                        }}
                    </div>
                    {move || {
                        let (state_token, label) =
                            session.with(|s| session_state_label(context, &s.state));
                        let icon = match state_token {
                            "playing" => {
                                view! { <Icon name=IconName::Play class="af-session-state-icon" /> }
                                    .into_any()
                            }
                            "paused" => {
                                view! { <Icon name=IconName::Pause class="af-session-state-icon" /> }
                                    .into_any()
                            }
                            "buffering" => {
                                view! { <Icon name=IconName::Clock class="af-session-state-icon" /> }
                                    .into_any()
                            }
                            "ended" => {
                                view! { <Icon name=IconName::Square class="af-session-state-icon" /> }
                                    .into_any()
                            }
                            _ => ().into_any(),
                        };
                        view! {
                            <span
                                data-testid="session-state"
                                class="af-session-state af-st-state"
                                data-state=state_token
                            >
                                {icon}
                                {label}
                            </span>
                        }
                    }}
                </div>

                {move || {
                    session.with(|s| {
                        let method_token = play_method_token(&s.play_method);
                        let method_tone = play_method_tone(method_token);
                        let method_text = session_method_chip_label(
                            context,
                            &s.play_method,
                            &s.hw_accel,
                            s.is_video_direct,
                            true,
                        );
                        let net_chip = s.is_lan.map(|is_lan| {
                            if is_lan {
                                ("lan", false, tt(context, "LAN"))
                            } else {
                                ("wan", true, tt(context, "WAN"))
                            }
                        });
                        let is_paused = s.state.trim().eq_ignore_ascii_case("paused");
                        let rate_chip = session_card_rate(context, s).map(|rate| {
                            let tip = is_paused.then(|| tt(context, "Stream bitrate"));
                            ("af-v2-chip af-st-chip tabular-nums", tip, rate)
                        });
                        let burn_in = has_subtitle_burn_in(s);
                        let has_chips = !method_text.is_empty()
                            || net_chip.is_some()
                            || rate_chip.is_some()
                            || burn_in;
                        has_chips.then(|| view! {
                            <div class="af-session-chips af-st-chips">
                                {(!method_text.is_empty()).then(|| view! {
                                    <span
                                        class="af-v2-chip af-st-chip af-method-badge"
                                        data-method=method_token
                                        data-tone=method_tone
                                    >
                                        {method_text}
                                    </span>
                                })}
                                {net_chip.map(|(net_token, is_wan, net_label)| view! {
                                    <span class="af-v2-chip af-st-chip af-net-pill" data-net=net_token>
                                        {is_wan.then(|| view! {
                                            <Icon name=IconName::Globe class="af-st-chip-icon" />
                                        })}
                                        {net_label}
                                    </span>
                                })}
                                {rate_chip.map(|(cls, tip, rate)| view! {
                                    <span class=cls title=tip>{rate}</span>
                                })}
                                {burn_in.then(|| view! {
                                    <span class="af-v2-chip af-st-chip af-burn-in">
                                        {tt(context, "Burn-in subtitles")}
                                    </span>
                                })}
                            </div>
                        })
                    })
                }}

                <div class="af-st-prog min-w-0">
                    {move || {
                        session.with(|s| {
                            let (playhead, buffer_seg) = session_buffer_geometry(s);
                            let buffered = effective_buffered_secs(s);
                            let is_paused_or_buf = matches!(
                                s.state.trim().to_ascii_lowercase().as_str(),
                                "paused" | "buffering"
                            );
                            let play_cls = if is_paused_or_buf {
                                "af-meter-paused"
                            } else {
                                "af-meter-play"
                            };
                            let progress_str = format!("{playhead:.0}");
                            let aria = match buffered {
                                Some(secs) => tt_with(
                                    context,
                                    "Playback progress: {progress}%, buffered ahead {buffer}",
                                    &[
                                        ("progress", &progress_str),
                                        ("buffer", &format_buffer_ahead(secs)),
                                    ],
                                ),
                                None => tt_with(
                                    context,
                                    "Playback progress: {progress}%",
                                    &[("progress", &progress_str)],
                                ),
                            };
                            let title_attr = aria.clone();
                            view! {
                                <div
                                    role="progressbar"
                                    aria-valuemin="0"
                                    aria-valuemax="100"
                                    aria-valuenow=progress_str
                                    aria-label=aria
                                    title=title_attr
                                    class="af-meter-wrap af-st-meter-wrap"
                                >
                                    <svg
                                        viewBox="0 0 100 6"
                                        preserveAspectRatio="none"
                                        class="af-meter af-st-meter"
                                        aria-hidden="true"
                                    >
                                        {buffer_seg.map(|(bx, bw)| view! {
                                            <rect
                                                x=format!("{bx:.2}")
                                                y="0"
                                                width=format!("{bw:.2}")
                                                height="6"
                                                class="af-meter-buffer"
                                            />
                                        })}
                                        <rect
                                            x="0"
                                            y="0"
                                            width=format!("{playhead:.2}")
                                            height="6"
                                            class=play_cls
                                        />
                                        {(playhead > 0.0 && playhead < 100.0 && buffer_seg.is_some()).then(|| {
                                            let gx = format!("{playhead:.2}");
                                            view! {
                                                <line
                                                    x1=gx.clone()
                                                    y1="0"
                                                    x2=gx
                                                    y2="6"
                                                    vector-effect="non-scaling-stroke"
                                                    shape-rendering="crispEdges"
                                                    class="af-meter-gap"
                                                />
                                            }
                                        })}
                                    </svg>
                                </div>
                            }
                        })
                    }}
                    {move || {
                        session.with(|s| {
                            let pos = s.position_secs.filter(|v| v.is_finite() && *v >= 0.0);
                            let dur = s.duration_secs.filter(|v| v.is_finite() && *v > 0.0);
                            let (playhead, _) = session_buffer_geometry(s);
                            let started = if s.started_at_observed && !s.started_at.trim().is_empty() {
                                let formatted = fmt_time(context, s.started_at.trim());
                                if !formatted.is_empty() && formatted != "—" {
                                    tt_with(context, "Started {time}", &[("time", &formatted)])
                                } else {
                                    String::new()
                                }
                            } else {
                                String::new()
                            };
                            let buffered = effective_buffered_secs(s);
                            let buffer_label = buffered.map(|secs| {
                                let ahead = format_buffer_ahead(secs);
                                let label = tt_with(context, "Buffer {ahead}", &[("ahead", &ahead)]);
                                let tip = tt_with(
                                    context,
                                    "Playback progress: {progress}%, buffered ahead {buffer}",
                                    &[("progress", &format!("{playhead:.0}")), ("buffer", &ahead)],
                                );
                                (label, tip)
                            });
                            let has_clock = pos.is_some() || dur.is_some();
                            let has_meta = has_clock || buffer_label.is_some() || !started.is_empty();
                            has_meta.then(|| view! {
                                <div class="af-session-meta-row af-st-prog-meta tabular-nums">
                                    <span class="af-session-meta-time af-st-prog-left">
                                        {match (pos, dur) {
                                            (Some(p), Some(d)) => view! {
                                                <b class="af-st-prog-pos">{format_playback_clock(p)}</b>
                                                <span class="af-v2-sep" aria-hidden="true">{"/"}</span>
                                                <span>{format_playback_clock(d)}</span>
                                                <span class="af-v2-sep" aria-hidden="true">{"·"}</span>
                                                <span>{format!("{playhead:.0}%")}</span>
                                            }
                                            .into_any(),
                                            (Some(p), None) => view! {
                                                <b class="af-st-prog-pos">{format_playback_clock(p)}</b>
                                            }
                                            .into_any(),
                                            (None, Some(d)) => view! {
                                                <span>{format_playback_clock(d)}</span>
                                            }
                                            .into_any(),
                                            (None, None) => ().into_any(),
                                        }}
                                        {buffer_label.map(|(lbl, tip)| view! {
                                            {has_clock.then(|| view! {
                                                <span class="af-v2-sep" aria-hidden="true">{"·"}</span>
                                            })}
                                            <span class="af-buffer-label" title=tip>{lbl}</span>
                                        })}
                                    </span>
                                    {(!started.is_empty()).then(|| view! {
                                        <span class="af-st-prog-started">{started}</span>
                                    })}
                                </div>
                            })
                        })
                    }}
                </div>

                <div class="af-session-facts-slot af-st-facts-slot min-w-0">
                    {move || {
                        session.with(|s| {
                            let SessionCardMediaTokens {
                                has_video,
                                video_tokens,
                                audio_container,
                                audio_tokens,
                                transfer_container,
                            } = session_card_media_tokens(context, s);

                            let sub_parts = [
                                s.subtitle_language.trim().to_string(),
                                s.subtitle_codec.trim().to_string(),
                            ]
                            .into_iter()
                            .filter(|p| !p.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                            let burn_in = has_subtitle_burn_in(s);

                            let transfer_bytes = s
                                .session_data_bytes
                                .filter(|v| v.is_finite() && *v > 0.0)
                                .map(crate::tabs::settings::bytes)
                                .unwrap_or_default();

                            let is_transcode = is_transcode_method(&s.play_method);
                            let hw_display =
                                hw_accel_display(&s.play_method, &s.hw_accel, s.is_video_direct);
                            let is_paused = s.state.trim().eq_ignore_ascii_case("paused");
                            let throttled = s.transcode_throttled == Some(true);
                            let speed_info = format_transcode_speed(context, s).and_then(|(title_key, display)| {
                                let rendered = match display {
                                    TranscodeRateDisplay::Multiplier(spd) => {
                                        tt_with(context, "Encode {speed}", &[("speed", &spd)])
                                    }
                                    TranscodeRateDisplay::Fps(fps) => {
                                        if is_paused {
                                            return None;
                                        }
                                        tt_with(context, "Encode {fps}", &[("fps", &fps)])
                                    }
                                };
                                Some((tt(context, title_key), rendered))
                            });
                            let reasons_full = s
                                .transcode_reasons
                                .iter()
                                .map(|r| fmt_label(r.trim()))
                                .filter(|r| !r.is_empty())
                                .collect::<Vec<_>>();
                            let reasons_tooltip = reasons_full.join(", ");
                            let show_transcode_callout = is_transcode
                                || !reasons_full.is_empty()
                                || speed_info.is_some()
                                || throttled;

                            let has_dl_facts = (has_video && !video_tokens.is_empty())
                                || audio_container.is_some()
                                || !audio_tokens.is_empty()
                                || !sub_parts.is_empty()
                                || burn_in
                                || !transfer_bytes.is_empty()
                                || transfer_container.is_some();

                            let mut tc_head_tokens: Vec<(Option<String>, String)> = Vec::new();
                            let mut tc_status_tokens: Vec<(Option<String>, String)> = Vec::new();
                            if show_transcode_callout {
                                if is_transcode {
                                    match hw_display {
                                        HwDisplay::Hardware(engine) => {
                                            tc_head_tokens.push((
                                                None,
                                                tt(context, "Hardware transcode"),
                                            ));
                                            tc_head_tokens.push((Some(engine.clone()), engine));
                                        }
                                        HwDisplay::Software => {
                                            tc_head_tokens.push((
                                                None,
                                                tt(context, "Software transcode"),
                                            ));
                                        }
                                        HwDisplay::AudioOnly => {
                                            tc_head_tokens
                                                .push((None, tt(context, "Audio transcode")));
                                        }
                                        HwDisplay::None => {
                                            tc_head_tokens.push((None, tt(context, "Transcode")));
                                        }
                                    }
                                } else {
                                    tc_head_tokens.push((None, tt(context, "Conversion")));
                                }
                                // r7 R2.1: rate and throttle state form one status group that
                                // wraps as a unit ("Encode 4.2× · Throttled"), so "Throttled"
                                // never drops to a line of its own and loses its "·".
                                if let Some((tip, spd)) = speed_info {
                                    tc_status_tokens.push((Some(tip), spd));
                                }
                                if throttled {
                                    tc_status_tokens.push((
                                        Some(tt(
                                            context,
                                            "Transcoder is comfortably ahead and idling",
                                        )),
                                        tt(context, "Throttled"),
                                    ));
                                }
                            }
                            let transcode_title =
                                (!reasons_tooltip.is_empty()).then_some(reasons_tooltip);
                            let reasons_shown: Vec<String> =
                                reasons_full.iter().take(2).cloned().collect();
                            let reasons_extra = reasons_full.len().saturating_sub(2);

                            let show_subtitles = has_video || !sub_parts.is_empty() || burn_in;
                            let callout_tone = session_conversion_callout_tone(&s.play_method);

                            view! {
                                {has_dl_facts.then(|| view! {
                                    <dl class="af-v2-facts af-session-facts af-st-facts">
                                        {has_video.then(|| view! {
                                            <div class="min-w-0 af-session-fact-video">
                                                <dt>{tt(context, "Video")}</dt>
                                                <dd class="af-fact-dd tabular-nums">
                                                    {if video_tokens.is_empty() {
                                                        view! { <span class="af-st-dim">{"—"}</span> }.into_any()
                                                    } else {
                                                        view! {
                                                            <div class="af-fact-line">
                                                                {video_tokens
                                                                    .into_iter()
                                                                    .map(|(tok, nowrap)| {
                                                                        if nowrap {
                                                                            let tip = tok.clone();
                                                                            view! {
                                                                                <span class="af-fact-token" title=tip>
                                                                                    <span class="af-fact-token-text">
                                                                                        {render_pipeline_text(tok)}
                                                                                    </span>
                                                                                </span>
                                                                            }
                                                                            .into_any()
                                                                        } else {
                                                                            view! {
                                                                                <span class="af-fact-token af-fact-token-wrap">
                                                                                    {render_pipeline_text(tok)}
                                                                                </span>
                                                                            }
                                                                            .into_any()
                                                                        }
                                                                    })
                                                                    .collect_view()}
                                                            </div>
                                                        }
                                                        .into_any()
                                                    }}
                                                </dd>
                                            </div>
                                        })}
                                        <div class="min-w-0 af-session-fact-audio">
                                            <dt>{tt(context, "Audio")}</dt>
                                            <dd class="af-fact-dd">
                                                {if audio_tokens.is_empty() {
                                                    view! { <span class="af-st-dim">{"—"}</span> }.into_any()
                                                } else {
                                                    view! {
                                                        <div class="af-fact-line">
                                                            {audio_tokens
                                                                .into_iter()
                                                                .map(|(tok, nowrap)| {
                                                                    if nowrap {
                                                                        let tip = tok.clone();
                                                                        view! {
                                                                            <span class="af-fact-token" title=tip>
                                                                                <span class="af-fact-token-text">
                                                                                    {render_pipeline_text(tok)}
                                                                                </span>
                                                                            </span>
                                                                        }
                                                                        .into_any()
                                                                    } else {
                                                                        view! {
                                                                            <span class="af-fact-token af-fact-token-wrap">
                                                                                {render_pipeline_text(tok)}
                                                                            </span>
                                                                        }
                                                                        .into_any()
                                                                    }
                                                                })
                                                                .collect_view()}
                                                        </div>
                                                    }
                                                    .into_any()
                                                }}
                                            </dd>
                                        </div>
                                        {audio_container.map(|tok| {
                                            let label = detail_label(context, "containerPipeline");
                                            let tip = tok.clone();
                                            view! {
                                                <div class="min-w-0 af-session-fact-container">
                                                    <dt>{label}</dt>
                                                    <dd class="af-fact-dd">
                                                        <div class="af-fact-line">
                                                            <span class="af-fact-token" title=tip>
                                                                <span class="af-fact-token-text">
                                                                    {render_pipeline_text(tok)}
                                                                </span>
                                                            </span>
                                                        </div>
                                                    </dd>
                                                </div>
                                            }
                                        })}
                                        {show_subtitles.then(|| view! {
                                            <div class="min-w-0">
                                                <dt>{tt(context, "Subtitles")}</dt>
                                                <dd class="break-words">
                                                    {if sub_parts.is_empty() && !burn_in {
                                                        view! { <span class="af-st-dim">{tt(context, "None")}</span> }.into_any()
                                                    } else {
                                                        let has_sub_parts = !sub_parts.is_empty();
                                                        view! {
                                                            {has_sub_parts.then(|| view! { <span>{sub_parts}</span> })}
                                                            {burn_in.then(|| view! {
                                                                {has_sub_parts.then(|| view! {
                                                                    <span class="af-v2-sep" aria-hidden="true">{"·"}</span>
                                                                })}
                                                                <span class="af-st-sub-burn">{tt(context, "burn-in")}</span>
                                                            })}
                                                        }
                                                        .into_any()
                                                    }}
                                                </dd>
                                            </div>
                                        })}
                                        // r4 B2.3: "17.2 GiB · MKV → MP4". Tabular figures only on
                                        // the size token (B2.4); the container token keeps its
                                        // normal glyph spacing.
                                        <div class="min-w-0 af-session-fact-transfer">
                                            <dt>{tt(context, "Transfer")}</dt>
                                            <dd class="af-fact-dd">
                                                {if transfer_bytes.is_empty() && transfer_container.is_none() {
                                                    view! { <span class="af-st-dim">{"—"}</span> }.into_any()
                                                } else {
                                                    let has_bytes = !transfer_bytes.is_empty();
                                                    view! {
                                                        <div class="af-fact-line">
                                                            {has_bytes.then(|| view! {
                                                                <span class="af-fact-token tabular-nums">
                                                                    <span class="af-fact-token-text">{transfer_bytes}</span>
                                                                </span>
                                                            })}
                                                            {transfer_container.map(|tok| {
                                                                let tip = tok.clone();
                                                                view! {
                                                                    <span class="af-fact-token" title=tip>
                                                                        <span class="af-fact-token-text">
                                                                            {render_pipeline_text(tok)}
                                                                        </span>
                                                                    </span>
                                                                }
                                                            })}
                                                        </div>
                                                    }
                                                    .into_any()
                                                }}
                                            </dd>
                                        </div>
                                    </dl>
                                })}
                                {show_transcode_callout.then(|| view! {
                                    <div
                                        class="af-v2-callout af-st-transcode"
                                        data-tone=callout_tone
                                        title=transcode_title
                                    >
                                        <div class="af-v2-callout-title af-st-tc-head">
                                            <Icon name=IconName::Cpu class="af-st-tc-icon" />
                                            <div class="af-fact-dd af-st-tc-tokens">
                                                <div class="af-fact-line">
                                                    {tc_head_tokens
                                                        .into_iter()
                                                        .map(|(tip, tok)| view! {
                                                            <span class="af-fact-token tabular-nums" title=tip>
                                                                <span class="af-fact-token-text">{tok}</span>
                                                            </span>
                                                        })
                                                        .collect_view()}
                                                    {(!tc_status_tokens.is_empty()).then(|| view! {
                                                        <span class="af-fact-group af-st-tc-status">
                                                            {tc_status_tokens
                                                                .into_iter()
                                                                .map(|(tip, tok)| view! {
                                                                    <span class="af-fact-token tabular-nums" title=tip>
                                                                        <span class="af-fact-token-text">{tok}</span>
                                                                    </span>
                                                                })
                                                                .collect_view()}
                                                        </span>
                                                    })}
                                                </div>
                                            </div>
                                        </div>
                                        {(!reasons_shown.is_empty()).then(|| view! {
                                            <div class="af-fact-dd af-st-tc-reasons">
                                                <div class="af-fact-line">
                                                    {reasons_shown
                                                        .into_iter()
                                                        .map(|reason| view! {
                                                            <span class="af-fact-token af-fact-token-wrap">
                                                                {reason}
                                                            </span>
                                                        })
                                                        .collect_view()}
                                                    {(reasons_extra > 0).then(|| view! {
                                                        <span class="af-fact-token af-st-tc-more">
                                                            {format!("(+{reasons_extra})")}
                                                        </span>
                                                    })}
                                                </div>
                                            </div>
                                        })}
                                    </div>
                                })}
                            }
                        })
                    }}
                </div>

                <div class="af-session-footer af-st-sess-foot">
                    <span class="af-st-sess-srv">
                        <Icon name=IconName::Server class="af-st-srv-icon" />
                        <span class="truncate">
                            {move || {
                                session.with(|s| {
                                    let name = s.server_name.trim();
                                    if !name.is_empty() {
                                        name.to_string()
                                    } else if !s.provider.trim().is_empty() {
                                        fmt_label(s.provider.trim())
                                    } else {
                                        tt(context, "Unrecorded")
                                    }
                                })
                            }}
                        </span>
                    </span>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm af-details-link"
                        data-variant="ghost"
                        on:click=move |_| {
                            let current = session.get_untracked();
                            let raw = raw_dashboard
                                .with_untracked(|data| {
                                    find_raw_live_session(data, &current.provider, &current.session_id)
                                })
                                .unwrap_or_else(|| serde_json::to_value(current).unwrap_or_default());
                            on_inspect.run(raw);
                        }
                    >
                        <span>{move || tt(context, "Playback details")}</span>
                        <Icon name=IconName::ChevronRight class="af-st-btn-chev" />
                    </button>
                </div>
            </div>
        </article>
    }
}

#[component]
pub(in crate::tabs::streaming) fn ActiveSessions(
    dashboard: crate::state::ApiResource,
    decoded: Memo<Dashboard>,
    servers: Signal<Vec<ProviderStatus>>,
    on_inspect: Callback<Value>,
    #[prop(optional)] on_configure: Option<Callback<ProviderStatus>>,
) -> impl IntoView {
    let context = app();
    let inspect = on_inspect;
    let summary_stats = Memo::new(move |_| {
        decoded.with(|record| {
            (!record.active_sessions.is_empty()).then(|| compute_live_summary_stats(record))
        })
    });
    let summary_updated_at = Memo::new(move |_| {
        decoded.with(|record| {
            if record.active_sessions.is_empty() {
                return String::new();
            }
            if record.live_summary.updated_at.trim().is_empty() {
                record.updated_at.clone()
            } else {
                record.live_summary.updated_at.clone()
            }
        })
    });
    let session_keys = Memo::new(move |_| {
        decoded.with(|record| {
            record
                .active_sessions
                .iter()
                .map(|r| (r.provider.clone(), r.session_id.clone()))
                .collect::<Vec<_>>()
        })
    });
    let session_count = Memo::new(move |_| decoded.with(|record| record.active_sessions.len()));
    let is_demo_mode = Memo::new(move |_| decoded.with(|record| record.live_summary.is_demo_mode));
    let provider_issues = Memo::new(move |_| {
        servers.with(|list| {
            list.iter()
                .map(ProviderStatus::ui_projection)
                .filter(|view| {
                    provider_connection_issue(&view.status, view.error_message.as_deref()).is_some()
                })
                .collect::<Vec<_>>()
        })
    });
    let provider_issue_keys = Memo::new(move |_| {
        provider_issues.with(|list| list.iter().map(provider_view_row_key).collect::<Vec<_>>())
    });
    let provider_issue_announcement = Memo::new(move |_| {
        provider_issues.with(|list| provider_issue_status_summary(context, list))
    });
    view! {
        <div class="af-st-live-stack">
            <Show when=move || { session_count.get() > 0 }>
                <div class="af-st-summary-wrap">
                    {move || {
                        let raw = summary_updated_at.get();
                        let updated = fmt_time(context, &raw);
                        (!raw.trim().is_empty() && !updated.is_empty() && updated != "—").then(|| {
                            view! {
                                <p class="sr-only">
                                    {tt_with(context, "Updated {updated}", &[("updated", &updated)])}
                                </p>
                            }
                        })
                    }}
                    {move || {
                        summary_stats.get().map(|st| {
                            let loc = crate::tabs::l10n::locale(context);
                            let active_str = format_library_count(st.active_count as u64, &loc);
                            let mut state_parts: Vec<String> = Vec::new();
                            if st.playing_count > 0 {
                                let count = format_library_count(st.playing_count as u64, &loc);
                                state_parts.push(tt_with(
                                    context,
                                    "{playing} playing",
                                    &[("playing", &count)],
                                ));
                            }
                            if st.paused_count > 0 {
                                let count = format_library_count(st.paused_count as u64, &loc);
                                state_parts.push(tt_with(
                                    context,
                                    "{paused} paused",
                                    &[("paused", &count)],
                                ));
                            }
                            if st.buffering_count > 0 {
                                let count = format_library_count(st.buffering_count as u64, &loc);
                                state_parts.push(tt_with(
                                    context,
                                    "{buffering} buffering",
                                    &[("buffering", &count)],
                                ));
                            }
                            let show_bw_tile = st.total_bandwidth_mbps.is_some()
                                || st.active_session_bytes.is_some();
                            let bw_text = st
                                .total_bandwidth_mbps
                                .map(|v| format_live_mbps(context, v))
                                .unwrap_or_else(|| "—".to_string());
                            let bytes_sub = st.active_session_bytes.map(|b| {
                                tt_with(
                                    context,
                                    "{bytes} transferred",
                                    &[("bytes", &crate::tabs::settings::bytes(b))],
                                )
                            });
                            let net_text = match (st.lan_streams, st.wan_streams) {
                                (Some(lan), Some(wan)) => {
                                    let lan_str = format_library_count(lan.max(0) as u64, &loc);
                                    let wan_str = format_library_count(wan.max(0) as u64, &loc);
                                    Some(tt_with(
                                        context,
                                        "{lan} LAN · {wan} WAN",
                                        &[("lan", &lan_str), ("wan", &wan_str)],
                                    ))
                                }
                                _ => None,
                            };
                            let transcode_main = format_transcode_engine_headline(context, &st);
                            let transcode_sub_parts = format_transcode_engine_sub_parts(context, &st);
                            let dp = st.direct_play;
                            let ds = st.direct_stream;
                            let tc = st.transcode;
                            let dp_str = format_library_count(dp.max(0) as u64, &loc);
                            let ds_str = format_library_count(ds.max(0) as u64, &loc);
                            let tc_str = format_library_count(tc.max(0) as u64, &loc);
                            let method_total = dp.max(0) + ds.max(0) + tc.max(0);
                            let tile_count = 3
                                + usize::from(show_bw_tile)
                                + usize::from(net_text.is_some());
                            let row_cls = |count: i64| {
                                if count == 0 {
                                    "af-st-method-item af-method-row-zero"
                                } else {
                                    "af-st-method-item"
                                }
                            };
                            view! {
                                <section
                                    class="af-v2-stats af-live-summary-grid af-st-kpis"
                                    data-tiles=tile_count.to_string()
                                    role="region"
                                    aria-label=tt(context, "Live playback summary")
                                >
                                    <div class="af-v2-panel af-v2-stat af-live-summary-tile af-st-kpi">
                                        <div class="af-v2-stat-label">
                                            <Icon name=IconName::Play class="af-st-kpi-icon" />
                                            <span>{tt(context, "Active streams")}</span>
                                        </div>
                                        <p
                                            class="af-v2-stat-value tabular-nums"
                                            data-testid="live-summary-active"
                                        >
                                            {active_str}
                                        </p>
                                        {(!state_parts.is_empty()).then(|| view! {
                                            <div class="af-v2-stat-sub af-fact-dd tabular-nums">
                                                <div class="af-fact-line">
                                                    {state_parts
                                                        .into_iter()
                                                        .map(|part| {
                                                            let tip = part.clone();
                                                            view! {
                                                                <span class="af-fact-token" title=tip>
                                                                    <span class="af-fact-token-text">{part}</span>
                                                                </span>
                                                            }
                                                        })
                                                        .collect_view()}
                                                </div>
                                            </div>
                                        })}
                                    </div>

                                    <div class="af-v2-panel af-v2-stat af-live-summary-tile af-st-kpi">
                                        <div class="af-v2-stat-label">
                                            <Icon name=IconName::Layers class="af-st-kpi-icon" />
                                            <span>{tt(context, "Play methods")}</span>
                                        </div>
                                        {(method_total > 0).then(|| view! {
                                            <div class="af-v2-stack af-st-method-stack" aria-hidden="true">
                                                {(dp > 0).then(|| view! {
                                                    <span
                                                        class="af-v2-stack-seg"
                                                        data-tone="ok"
                                                        style:flex-grow=dp.to_string()
                                                    ></span>
                                                })}
                                                {(ds > 0).then(|| view! {
                                                    <span
                                                        class="af-v2-stack-seg"
                                                        data-tone="accent"
                                                        style:flex-grow=ds.to_string()
                                                    ></span>
                                                })}
                                                {(tc > 0).then(|| view! {
                                                    <span
                                                        class="af-v2-stack-seg"
                                                        data-tone="warn"
                                                        style:flex-grow=tc.to_string()
                                                    ></span>
                                                })}
                                            </div>
                                        })}
                                        <ul class="af-v2-legend af-st-method-legend tabular-nums">
                                            <li class=row_cls(dp) data-method="direct-play">
                                                <span
                                                    class="af-v2-dot af-method-dot"
                                                    data-tone="ok"
                                                    data-method="direct-play"
                                                    aria-hidden="true"
                                                ></span>
                                                <span>
                                                    <b>{dp_str}</b>{" "}{tt(context, "Direct Play")}
                                                </span>
                                            </li>
                                            <li class=row_cls(ds) data-method="direct-stream">
                                                <span
                                                    class="af-v2-dot af-method-dot"
                                                    data-tone="accent"
                                                    data-method="direct-stream"
                                                    aria-hidden="true"
                                                ></span>
                                                <span>
                                                    <b>{ds_str}</b>{" "}{tt(context, "Direct Stream")}
                                                </span>
                                            </li>
                                            <li class=row_cls(tc) data-method="transcode">
                                                <span
                                                    class="af-v2-dot af-method-dot"
                                                    data-tone="warn"
                                                    data-method="transcode"
                                                    aria-hidden="true"
                                                ></span>
                                                <span>
                                                    <b>{tc_str}</b>{" "}{tt(context, "Transcode")}
                                                </span>
                                            </li>
                                        </ul>
                                    </div>

                                    {show_bw_tile.then(|| view! {
                                        <div class="af-v2-panel af-v2-stat af-live-summary-tile af-st-kpi">
                                            <div class="af-v2-stat-label">
                                                <Icon name=IconName::Gauge class="af-st-kpi-icon" />
                                                <span>{tt(context, "Total bandwidth")}</span>
                                            </div>
                                            <p class="af-v2-stat-value tabular-nums">
                                                {render_stat_segments(&bw_text)}
                                            </p>
                                            {bytes_sub.map(|sub| view! {
                                                <p class="af-v2-stat-sub tabular-nums">{sub}</p>
                                            })}
                                        </div>
                                    })}

                                    {net_text.map(|net| view! {
                                        <div class="af-v2-panel af-v2-stat af-live-summary-tile af-st-kpi">
                                            <div class="af-v2-stat-label">
                                                <Icon name=IconName::Globe class="af-st-kpi-icon" />
                                                <span>{tt(context, "Network")}</span>
                                            </div>
                                            <p class="af-v2-stat-value tabular-nums">
                                                {render_stat_segments(&net)}
                                            </p>
                                        </div>
                                    })}

                                    <div class="af-v2-panel af-v2-stat af-live-summary-tile af-st-kpi">
                                        <div class="af-v2-stat-label">
                                            <Icon name=IconName::Cpu class="af-st-kpi-icon" />
                                            <span>{tt(context, "Transcode engine")}</span>
                                        </div>
                                        <p class="af-v2-stat-value tabular-nums">
                                            {render_stat_segments(&transcode_main)}
                                        </p>
                                        {(!transcode_sub_parts.is_empty()).then(|| view! {
                                            <div class="af-v2-stat-sub af-fact-dd">
                                                <div class="af-fact-line">
                                                    {transcode_sub_parts
                                                        .into_iter()
                                                        .map(|part| {
                                                            let tip = part.clone();
                                                            view! {
                                                                <span class="af-fact-token" title=tip>
                                                                    <span class="af-fact-token-text">{part}</span>
                                                                </span>
                                                            }
                                                        })
                                                        .collect_view()}
                                                </div>
                                            </div>
                                        })}
                                    </div>
                                </section>
                            }
                        })
                    }}
                </div>
            </Show>

            <section class="af-section af-st-now-section min-w-0 max-w-full">
                <div class="af-v2-section-head af-st-now-head">
                    <div class="af-st-now-title-group">
                        <h2 class="af-section-title">{move || tt(context, "Now playing")}</h2>
                        <Show when=move || is_demo_mode.get()>
                            <span
                                class="af-v2-chip af-st-demo-chip"
                                data-tone="accent"
                                data-testid="streaming-demo-chip"
                            >
                                {move || tt(context, "Demo")}
                            </span>
                        </Show>
                        {move || {
                            let count = session_count.get();
                            (count > 0).then(|| {
                                let loc = crate::tabs::l10n::locale(context);
                                let count_str = format_library_count(count as u64, &loc);
                                let label = if count == 1 {
                                    tt(context, "1 session")
                                } else {
                                    tt_with(context, "{count} sessions", &[("count", &count_str)])
                                };
                                view! {
                                    <span class="af-v2-meta tabular-nums">{label}</span>
                                }
                            })
                        }}
                    </div>
                </div>

                <div class="af-st-now-body">
                    <p
                        role="status"
                        class=move || {
                            if provider_issue_announcement.with(String::is_empty) {
                                "af-st-live-empty"
                            } else {
                                "sr-only"
                            }
                        }
                    >
                        {move || provider_issue_announcement.get()}
                    </p>
                    <div
                        class=move || {
                            if provider_issue_keys.with(Vec::is_empty) {
                                "af-st-issue-stack af-st-issue-stack--empty"
                            } else {
                                "af-st-issue-stack"
                            }
                        }
                    >
                        <For
                            each=move || provider_issue_keys.get()
                            key=|row_key| row_key.clone()
                            let:row_key
                        >
                            {
                                let lookup_key = row_key.clone();
                                let issue_row = Memo::new(move |_| {
                                    provider_issues.with(|list| {
                                        list.iter()
                                            .find(|s| provider_view_row_key(s) == lookup_key)
                                            .cloned()
                                    })
                                });
                                let row_tone = Memo::new(move |_| {
                                    issue_row.with(|row| {
                                        row.as_ref()
                                            .map(|s| provider_issue_callout_tone_for_status(&s.status))
                                            .unwrap_or("bad")
                                    })
                                });
                                let row_headline = Memo::new(move |_| {
                                    issue_row.with(|row| {
                                        let Some(server) = row else {
                                            return String::new();
                                        };
                                        let issue_key = provider_connection_issue(
                                            &server.status,
                                            server.error_message.as_deref(),
                                        )
                                        .unwrap_or_default();
                                        let name = if server.name.trim().is_empty() {
                                            fmt_label(&server.provider)
                                        } else {
                                            server.name.clone()
                                        };
                                        format!("{} · {}", name, tt(context, issue_key))
                                    })
                                });
                                let row_detail = Memo::new(move |_| {
                                    issue_row.with(|row| {
                                        let server = row.as_ref()?;
                                        let issue_key = provider_connection_issue(
                                            &server.status,
                                            server.error_message.as_deref(),
                                        )
                                        .unwrap_or_default();
                                        server
                                            .error_message
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|msg| !msg.is_empty() && *msg != issue_key)
                                            .map(|msg| tt(context, msg))
                                    })
                                });
                                view! {
                                    <div
                                        class="af-v2-callout af-st-issue-callout"
                                        data-tone=move || row_tone.get()
                                    >
                                        <div class="af-st-issue-main">
                                            <Icon
                                                name=IconName::CircleAlert
                                                class="af-st-callout-icon"
                                            />
                                            <div class="af-st-issue-copy">
                                                <span class="af-st-issue-title">
                                                    {move || row_headline.get()}
                                                </span>
                                                <Show when=move || row_detail.with(Option::is_some)>
                                                    <span class="af-st-issue-detail">
                                                        {move || row_detail.get().unwrap_or_default()}
                                                    </span>
                                                </Show>
                                            </div>
                                        </div>
                                        <Show when=move || context.is_admin()>
                                            <button
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm af-st-issue-btn"
                                                disabled=move || {
                                                    !context.can_write_area(
                                                        crate::state::PeerArea::Settings,
                                                    )
                                                }
                                                title=move || {
                                                    context
                                                        .area_block_reason(
                                                            crate::state::PeerArea::Settings,
                                                            true,
                                                        )
                                                        .unwrap_or_default()
                                                }
                                                on:click=move |_| {
                                                    if !context.is_admin_untracked()
                                                        || !context.can_write_area_untracked(
                                                            crate::state::PeerArea::Settings,
                                                        )
                                                    {
                                                        return;
                                                    }
                                                    if let (Some(cb), Some(view)) =
                                                        (on_configure, issue_row.get_untracked())
                                                    {
                                                        cb.run(view.to_provider_status());
                                                    }
                                                }
                                            >
                                                <Icon
                                                    name=IconName::Settings
                                                    class="af-st-btn-icon"
                                                />
                                                <span>
                                                    {move || {
                                                        tt(context, "Connection & identity")
                                                    }}
                                                </span>
                                            </button>
                                        </Show>
                                    </div>
                                }
                            }
                        </For>
                    </div>
                    <div
                        class=active_sessions_grid_class()
                        data-count=move || session_count.get().to_string()
                    >
                        <For
                            each=move || session_keys.get()
                            key=|key| key.clone()
                            children=move |(provider, id)| {
                                let session = Memo::new(move |_| {
                                    decoded.with(|record| {
                                        record
                                            .active_sessions
                                            .iter()
                                            .find(|s| s.session_id == id && s.provider == provider)
                                            .cloned()
                                            .unwrap_or_default()
                                    })
                                });
                                view! {
                                    <LiveSession
                                        session
                                        raw_dashboard=dashboard.data
                                        servers
                                        on_inspect=inspect
                                    />
                                }
                            }
                        />
                    </div>
                    <Show when=move || {
                        !dashboard.loading.get()
                            && dashboard.error.with(Option::is_none)
                            && !dashboard.data.with(Value::is_null)
                            && decoded.with(|d| d.active_sessions.is_empty())
                    }>
                        // r4 B2.6: same `.af-empty` markup and text as the shared
                        // EmptyState, plus a neutral 20px Tv icon (EmptyState has no
                        // icon slot, and its Rust is shared by every tab).
                        <div class="af-empty af-st-now-empty min-w-0 max-w-full">
                            <Icon name=IconName::Tv class="af-st-now-empty-icon" />
                            <h3>{move || tt(context, "No active playback sessions")}</h3>
                            <p>
                                {move || {
                                    tt(
                                        context,
                                        "Live sessions refresh every five seconds while this page is visible.",
                                    )
                                }}
                            </p>
                        </div>
                    </Show>
                </div>
            </section>
        </div>
    }
}
