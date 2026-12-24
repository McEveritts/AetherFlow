//! Per-app network usage from systemd IP accounting.
//!
//! systemd counts the IP traffic of every socket a unit opens. The metrics
//! recorder reads those counters once a minute, stores the change per app and
//! asks the runner to turn accounting on where it is off.
//!
//! `systemctl daemon-reload` stops the counters of running units (seen on systemd
//! 257): they read "[no data]" until the property is set again, then continue
//! from the old total. Every package operation reloads systemd, so a unit without
//! data is set again and its baseline survives the gap. The traffic inside the
//! gap, at most about a minute, is lost.
//!
//! The counters include loopback, so a request proxied by Apache is counted for
//! Apache and again for the app. WireGuard runs in the kernel and has no unit. A
//! running NFS server keeps its sockets outside its unit's cgroup. Neither can be
//! measured here.
use crate::service_status::{
    is_queryable_unit_name, status_command_output, systemd_show_blocks, MAX_UNITS_PER_SHOW,
};
use crate::ServiceStatusItem;
use once_cell::sync::Lazy;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(not(test))]
const SHOW_TIMEOUT: Duration = Duration::from_secs(5);
/// Tests run a script in place of `systemctl`, which can take seconds on a busy machine.
#[cfg(test)]
const SHOW_TIMEOUT: Duration = Duration::from_secs(60);
/// Requests per unit before waiting [`ENABLE_RETRY`]. One can be undone by a
/// `daemon-reload` before the next sample, so a single failure proves nothing.
const ENABLE_ATTEMPTS: u32 = 3;
const ENABLE_RETRY: Duration = Duration::from_secs(15 * 60);
/// Rates older than this no longer describe the present.
const RATE_MAX_AGE: Duration = Duration::from_secs(180);
const SHOW_PROPERTIES: &str =
    "--property=Id,ActiveState,InvocationID,IPAccounting,IPIngressBytes,IPEgressBytes";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementStatus {
    /// No sample has returned counters yet.
    #[default]
    Starting,
    Active,
    /// Accounting is on, but systemd reports no data. The kernel or container
    /// does not allow the BPF programs it needs.
    Unsupported,
    /// systemd could not be read, or accounting could not be turned on.
    Unavailable,
    /// Turned off with `AF_APP_NETWORK_ACCOUNTING=false`.
    Disabled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AppRate {
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct App {
    id: String,
    name: String,
    units: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UnitSample {
    id: String,
    active: bool,
    accounting: bool,
    invocation: String,
    counters: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Baseline {
    invocation: String,
    counters: (u64, u64),
}

#[derive(Default)]
struct Sampler {
    /// Last known counters per unit. Zero if accounting was off or the unit was
    /// stopped, because its counters start from zero after that.
    baselines: HashMap<String, Baseline>,
    names: HashMap<String, String>,
    rates: HashMap<String, AppRate>,
    sampled_at: Option<Instant>,
    /// Requests to turn accounting on since a unit last returned data.
    attempts: HashMap<String, u32>,
    attempts_since: Option<Instant>,
    status: MeasurementStatus,
}

static SAMPLER: Lazy<Mutex<Sampler>> = Lazy::new(|| Mutex::new(Sampler::default()));

fn sampler() -> std::sync::MutexGuard<'static, Sampler> {
    SAMPLER.lock().unwrap_or_else(|error| error.into_inner())
}

fn accounting_disabled() -> bool {
    std::env::var("AF_APP_NETWORK_ACCOUNTING")
        .is_ok_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "false" | "0"))
}

/// systemd unit name with its suffix, or `None` if the unit owns no traffic.
fn measurable_unit(unit: &str) -> Option<String> {
    if unit.starts_with("wg-quick@") || unit.ends_with(".timer") {
        return None;
    }
    if unit.ends_with(".service") || unit.ends_with(".socket") {
        return Some(unit.to_string());
    }
    Some(format!("{unit}.service"))
}

fn apps_from_inventory(inventory: HashMap<String, ServiceStatusItem>) -> Vec<App> {
    let mut apps: Vec<App> = inventory
        .into_iter()
        .filter(|(_, item)| item.managed_by == "systemd")
        .map(|(name, item)| App {
            units: item
                .units
                .iter()
                .filter_map(|unit| measurable_unit(unit))
                .collect(),
            id: item.id,
            name,
        })
        .filter(|app| !app.id.is_empty() && !app.units.is_empty())
        .collect();
    apps.sort_by(|a, b| a.id.cmp(&b.id));
    apps
}

fn parse_counter(value: &str) -> Option<u64> {
    // systemd prints "[no data]", or the unset marker on older releases.
    value.parse().ok().filter(|bytes| *bytes != u64::MAX)
}

/// One entry per requested unit, in request order.
fn parse_show_output(stdout: &str) -> Vec<UnitSample> {
    let mut samples = Vec::with_capacity(MAX_UNITS_PER_SHOW);
    samples.extend(systemd_show_blocks(stdout).map(|block| {
        let mut sample = UnitSample::default();
        let (mut rx, mut tx) = (None, None);
        for (key, value) in block.lines().filter_map(|line| line.split_once('=')) {
            match key {
                "Id" => sample.id = value.to_string(),
                "ActiveState" => {
                    sample.active = matches!(value, "active" | "activating" | "reloading")
                }
                "InvocationID" => sample.invocation = value.to_string(),
                "IPAccounting" => sample.accounting = value == "yes",
                "IPIngressBytes" => rx = parse_counter(value),
                "IPEgressBytes" => tx = parse_counter(value),
                _ => {}
            }
        }
        sample.counters = rx.zip(tx);
        sample
    }));
    samples
}

/// Traffic since `previous`. Without one, the counter may cover days that were
/// never sampled, so it only becomes the next baseline.
fn traffic_since(previous: Option<&Baseline>, now: &UnitSample) -> Option<(u64, u64)> {
    let (rx, tx) = now.counters?;
    let previous = previous?;
    let restarted = previous.invocation != now.invocation
        || rx < previous.counters.0
        || tx < previous.counters.1;
    Some(if restarted {
        (rx, tx)
    } else {
        (rx - previous.counters.0, tx - previous.counters.1)
    })
}

#[derive(Debug, Default, PartialEq)]
struct Round {
    traffic: BTreeMap<String, (u64, u64)>,
    needs_accounting: Vec<String>,
}

impl Sampler {
    fn record(&mut self, apps: &[App], samples: &[UnitSample], now: Instant) -> Round {
        let elapsed = self
            .sampled_at
            .map(|at| now.duration_since(at).as_secs_f64())
            .filter(|seconds| *seconds > 0.0);
        if self
            .attempts_since
            .is_some_and(|since| now.duration_since(since) >= ENABLE_RETRY)
        {
            self.attempts.clear();
            self.attempts_since = None;
        }
        let mut round = Round::default();
        let mut baselines = HashMap::new();
        let mut seen = HashSet::new();
        let mut measured = false;
        let mut gave_up: Option<MeasurementStatus> = None;

        let requested = apps
            .iter()
            .flat_map(|app| app.units.iter().map(move |unit| (app, unit)));
        for ((app, unit), sample) in requested.zip(samples) {
            // Two apps can name the same unit through an alias. Count it once.
            if sample.id.is_empty() || !seen.insert(sample.id.as_str()) {
                continue;
            }
            let previous = self.baselines.remove(&sample.id);
            if let Some(counters) = sample.counters {
                measured = true;
                self.attempts.remove(unit);
                if let Some((rx, tx)) = traffic_since(previous.as_ref(), sample) {
                    let total = round.traffic.entry(app.id.clone()).or_default();
                    total.0 = total.0.saturating_add(rx);
                    total.1 = total.1.saturating_add(tx);
                }
                baselines.insert(
                    sample.id.clone(),
                    Baseline {
                        invocation: sample.invocation.clone(),
                        counters,
                    },
                );
                continue;
            }

            if sample.active {
                let attempts = self.attempts.entry(unit.clone()).or_default();
                if *attempts < ENABLE_ATTEMPTS {
                    *attempts += 1;
                    self.attempts_since.get_or_insert(now);
                    round.needs_accounting.push(unit.clone());
                } else {
                    gave_up = Some(if sample.accounting {
                        MeasurementStatus::Unsupported
                    } else {
                        MeasurementStatus::Unavailable
                    });
                }
            }
            // An active unit with accounting on has a total that is hidden for
            // now. If it was never seen, the next value must not count as new.
            let hidden = sample.active && sample.accounting;
            if let Some(baseline) = previous.or_else(|| {
                (!hidden).then(|| Baseline {
                    invocation: sample.invocation.clone(),
                    counters: (0, 0),
                })
            }) {
                baselines.insert(sample.id.clone(), baseline);
            }
        }

        self.rates = elapsed
            .map(|seconds| {
                round
                    .traffic
                    .iter()
                    .map(|(id, (rx, tx))| {
                        let rate = AppRate {
                            rx_bytes_per_sec: *rx as f64 / seconds,
                            tx_bytes_per_sec: *tx as f64 / seconds,
                        };
                        (id.clone(), rate)
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.names = apps
            .iter()
            .map(|app| (app.id.clone(), app.name.clone()))
            .collect();
        self.baselines = baselines;
        self.sampled_at = Some(now);
        self.status = match (measured, gave_up) {
            (true, _) => MeasurementStatus::Active,
            (false, Some(status)) => status,
            // Between a daemon-reload and the next sample no unit has data.
            (false, None) if self.status == MeasurementStatus::Active => self.status,
            (false, None) => MeasurementStatus::Starting,
        };
        round.traffic.retain(|_, (rx, tx)| *rx > 0 || *tx > 0);
        round
    }
}

/// One sample per unit of `apps`, in order. A unit that systemd cannot be asked
/// about gets an empty sample, which [`Sampler::record`] skips.
fn read_units(apps: &[App]) -> anyhow::Result<Vec<UnitSample>> {
    let units: Vec<&str> = apps
        .iter()
        .flat_map(|app| app.units.iter().map(String::as_str))
        .collect();
    let mut samples = vec![UnitSample::default(); units.len()];
    let readable: Vec<usize> = (0..units.len())
        .filter(|index| is_queryable_unit_name(units[*index]))
        .collect();
    for group in readable.chunks(MAX_UNITS_PER_SHOW) {
        let mut args = Vec::with_capacity(3 + group.len());
        args.extend(["show", SHOW_PROPERTIES, "--"]);
        args.extend(group.iter().map(|index| units[*index]));
        let output = status_command_output("systemctl", &args, SHOW_TIMEOUT)?;
        anyhow::ensure!(
            output.status.success(),
            "systemctl show failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let answers = parse_show_output(&String::from_utf8_lossy(&output.stdout));
        anyhow::ensure!(
            answers.len() == group.len(),
            "systemctl show returned {} of {} units",
            answers.len(),
            group.len()
        );
        for (index, answer) in group.iter().zip(answers) {
            samples[*index] = answer;
        }
    }
    Ok(samples)
}

/// Reads and stores one sample. Returns the units that need accounting turned
/// on, or on again.
fn sample_blocking() -> anyhow::Result<Vec<String>> {
    let apps = apps_from_inventory(crate::get_active_services()?);
    if apps.is_empty() {
        return Ok(Vec::new());
    }
    let samples = read_units(&apps)?;
    let round = sampler().record(&apps, &samples, Instant::now());
    if !round.traffic.is_empty() {
        let usage: Vec<af_db::AppNetworkUsage> = round
            .traffic
            .into_iter()
            .map(|(app_id, (rx, tx))| af_db::AppNetworkUsage {
                app_id,
                rx_bytes: i64::try_from(rx).unwrap_or(i64::MAX),
                tx_bytes: i64::try_from(tx).unwrap_or(i64::MAX),
            })
            .collect();
        af_db::add_app_network_usage(
            &mut *af_db::get_conn()?,
            chrono::Utc::now().timestamp(),
            &usage,
        )?;
    }
    Ok(round.needs_accounting)
}

/// Takes one sample. Called by the metrics recorder every minute.
pub(crate) async fn sample() {
    if accounting_disabled() {
        sampler().status = MeasurementStatus::Disabled;
        return;
    }
    let units = match tokio::task::spawn_blocking(sample_blocking)
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result)
    {
        Ok(units) => units,
        Err(error) => {
            tracing::warn!(%error, "app network usage sample failed");
            sampler().status = MeasurementStatus::Unavailable;
            return;
        }
    };
    if units.is_empty() {
        return;
    }
    match af_runner::dispatch_network_accounting(units).await {
        Ok(outcome) => {
            tracing::info!(units = outcome.enabled.len(), "IP accounting turned on");
            if !outcome.failed.is_empty() {
                tracing::warn!(failed = ?outcome.failed, "IP accounting left off for some units");
            }
        }
        Err(error) => tracing::warn!(%error, "could not turn on IP accounting"),
    }
}

pub fn measurement_status() -> MeasurementStatus {
    sampler().status
}

/// Display names of the apps in the latest sample, by app ID.
pub fn app_names() -> HashMap<String, String> {
    sampler().names.clone()
}

/// Rates over the last sampling interval, or `None` without a recent sample.
pub fn current_rates() -> Option<HashMap<String, AppRate>> {
    let state = sampler();
    let fresh = state
        .sampled_at
        .is_some_and(|at| at.elapsed() <= RATE_MAX_AGE);
    (fresh && state.status == MeasurementStatus::Active && !state.rates.is_empty())
        .then(|| state.rates.clone())
}

/// Sums the rates of `ids`. `None` if none of them was measured.
pub fn combined_rate(rates: &HashMap<String, AppRate>, ids: &[&str]) -> Option<AppRate> {
    ids.iter()
        .enumerate()
        // An ID that is named twice counts once.
        .filter(|(index, id)| !ids[..*index].contains(*id))
        .filter_map(|(_, id)| rates.get(*id).copied())
        .reduce(|a, b| AppRate {
            rx_bytes_per_sec: a.rx_bytes_per_sec + b.rx_bytes_per_sec,
            tx_bytes_per_sec: a.tx_bytes_per_sec + b.tx_bytes_per_sec,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, units: &[&str]) -> App {
        App {
            id: id.to_string(),
            name: id.to_uppercase(),
            units: units.iter().map(|unit| unit.to_string()).collect(),
        }
    }

    fn unit(id: &str, invocation: &str, counters: Option<(u64, u64)>) -> UnitSample {
        UnitSample {
            id: id.to_string(),
            active: true,
            accounting: true,
            invocation: invocation.to_string(),
            counters,
        }
    }

    #[test]
    fn parses_blocks_in_order_and_treats_missing_counters_as_unknown() {
        let samples = parse_show_output(
            "IPIngressBytes=10\nIPEgressBytes=20\nIPAccounting=yes\nId=a.service\nActiveState=active\nInvocationID=x\n\n\
             IPIngressBytes=[no data]\nIPEgressBytes=[no data]\nIPAccounting=no\nId=b.service\nActiveState=inactive\nInvocationID=\n\n\
             IPIngressBytes=18446744073709551615\nIPEgressBytes=18446744073709551615\nIPAccounting=yes\nId=c.service\nActiveState=active\nInvocationID=z\n",
        );
        assert_eq!(samples[0], unit("a.service", "x", Some((10, 20))));
        assert_eq!(samples[1].id, "b.service");
        assert!(!samples[1].active && !samples[1].accounting);
        assert_eq!(samples[1].counters, None);
        assert_eq!(samples[2].counters, None);
    }

    #[test]
    fn restarts_count_from_zero_and_the_first_sample_is_only_a_baseline() {
        let apps = [app("jellyfin", &["jellyfin.service"])];
        let start = Instant::now();
        let mut sampler = Sampler::default();
        let mut step = |seconds, sample| {
            sampler
                .record(&apps, &[sample], start + Duration::from_secs(seconds))
                .traffic
                .get("jellyfin")
                .copied()
        };
        let id = "jellyfin.service";
        assert_eq!(step(0, unit(id, "one", Some((900, 900)))), None);
        assert_eq!(
            step(60, unit(id, "one", Some((960, 1_500)))),
            Some((60, 600))
        );
        assert_eq!(
            step(120, unit(id, "two", Some((970, 1_600)))),
            Some((970, 1_600))
        );
        assert_eq!(sampler.rates["jellyfin"].rx_bytes_per_sec, 970.0 / 60.0);
    }

    #[test]
    fn units_are_summed_per_app_and_shared_units_are_counted_once() {
        let apps = [
            app("paperless", &["web.service", "worker.service"]),
            app("alias", &["web-alias.service"]),
        ];
        let start = Instant::now();
        let mut sampler = Sampler::default();
        let sample = |bytes| {
            [
                unit("web.service", "a", Some((bytes, 0))),
                unit("worker.service", "b", Some((bytes, 0))),
                unit("web.service", "a", Some((bytes, 0))),
            ]
        };
        sampler.record(&apps, &sample(0), start);
        let round = sampler.record(&apps, &sample(10), start + Duration::from_secs(60));
        assert_eq!(
            round.traffic,
            BTreeMap::from([("paperless".into(), (20, 0))])
        );
    }

    #[test]
    fn a_daemon_reload_neither_loses_the_baseline_nor_counts_the_total_twice() {
        let apps = [app("jellyfin", &["jellyfin.service"])];
        let id = "jellyfin.service";
        let start = Instant::now();
        let mut sampler = Sampler::default();
        let mut step = |minute: u64, counters| {
            let now = start + Duration::from_secs(minute * 60);
            let round = sampler.record(&apps, &[unit(id, "one", counters)], now);
            (
                round.traffic.get("jellyfin").copied(),
                round.needs_accounting.len(),
                sampler.status,
            )
        };
        let active = MeasurementStatus::Active;
        assert_eq!(step(0, Some((10, 5_000))), (None, 0, active));
        // The reload hides the counters. The unit is set again and continues.
        assert_eq!(step(1, None), (None, 1, active));
        assert_eq!(step(2, Some((10, 5_300))), (Some((0, 300)), 0, active));
    }

    #[test]
    fn a_hidden_total_seen_first_after_a_start_is_not_counted() {
        let apps = [app("jellyfin", &["jellyfin.service"])];
        let id = "jellyfin.service";
        let start = Instant::now();
        let minute = Duration::from_secs(60);
        let mut sampler = Sampler::default();
        sampler.record(&apps, &[unit(id, "one", None)], start);
        let total = unit(id, "one", Some((9_000, 9_000)));
        assert!(sampler
            .record(&apps, &[total], start + minute)
            .traffic
            .is_empty());
        let next = unit(id, "one", Some((9_001, 9_002)));
        let round = sampler.record(&apps, &[next], start + 2 * minute);
        assert_eq!(round.traffic["jellyfin"], (1, 2));
    }

    #[test]
    fn status_separates_missing_accounting_from_missing_kernel_support() {
        for (accounting, gave_up) in [
            (true, MeasurementStatus::Unsupported),
            (false, MeasurementStatus::Unavailable),
        ] {
            let apps = [app("jellyfin", &["jellyfin.service"])];
            let mut silent = unit("jellyfin.service", "a", None);
            silent.accounting = accounting;
            let start = Instant::now();
            let mut sampler = Sampler::default();
            let mut step = |at| {
                let round = sampler.record(&apps, &[silent.clone()], start + at);
                (round.needs_accounting.len(), sampler.status)
            };
            for minute in 0..u64::from(ENABLE_ATTEMPTS) {
                let at = Duration::from_secs(minute * 60);
                assert_eq!(step(at), (1, MeasurementStatus::Starting));
            }
            assert_eq!(step(Duration::from_secs(600)), (0, gave_up));
            assert_eq!(step(ENABLE_RETRY).0, 1);
        }
    }

    #[test]
    fn stopped_units_are_left_alone_and_count_in_full_after_they_start() {
        let apps = [app("jellyfin", &["jellyfin.service"])];
        let mut stopped = unit("jellyfin.service", "", None);
        stopped.active = false;
        let start = Instant::now();
        let mut sampler = Sampler::default();
        let round = sampler.record(&apps, &[stopped], start);
        assert!(round.needs_accounting.is_empty());
        let running = unit("jellyfin.service", "one", Some((5, 7)));
        let round = sampler.record(&apps, &[running], start + Duration::from_secs(60));
        assert_eq!(round.traffic["jellyfin"], (5, 7));
    }

    #[test]
    fn units_without_their_own_sockets_are_not_measured() {
        assert_eq!(
            measurable_unit("qbittorrent").as_deref(),
            Some("qbittorrent.service")
        );
        assert_eq!(
            measurable_unit("librespeed.socket").as_deref(),
            Some("librespeed.socket")
        );
        assert_eq!(measurable_unit("wg-quick@wg0"), None);
        assert_eq!(measurable_unit("recyclarr.timer"), None);
    }

    #[test]
    fn combined_rates_count_each_named_app_once() {
        let rate = |rx, tx| AppRate {
            rx_bytes_per_sec: rx,
            tx_bytes_per_sec: tx,
        };
        let rates = HashMap::from([
            ("deluge".to_string(), rate(1.0, 10.0)),
            ("rtorrent".to_string(), rate(2.0, 20.0)),
            ("plex".to_string(), rate(4.0, 40.0)),
        ]);
        let ids = ["deluge", "rtorrent", "deluge", "absent"];
        assert_eq!(combined_rate(&rates, &ids), Some(rate(3.0, 30.0)));
        assert_eq!(combined_rate(&rates, &["absent"]), None);
        assert_eq!(combined_rate(&rates, &[]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn large_fleets_are_read_in_groups_and_unsafe_names_are_skipped() {
        use crate::inventory_regressions::{isolated, Fixture};
        if !isolated(
            "network_usage::tests::large_fleets_are_read_in_groups_and_unsafe_names_are_skipped",
        ) {
            return;
        }
        let fixture = Fixture::new();
        // The unit number is its byte count.
        let show = r#"
printf '%s\n' "$*" >> "$AF_STATUS_CALLS"
shift 3
for unit; do
  number=${unit#unit-}; number=${number%.service}
  printf 'Id=%s\nActiveState=active\nInvocationID=x\nIPAccounting=yes\nIPIngressBytes=%s\nIPEgressBytes=0\n\n' "$unit" "$number"
done
"#;
        fixture.command("systemctl", show);
        let calls = || {
            let calls = std::fs::read_to_string(&fixture.calls).unwrap_or_default();
            let _ = std::fs::remove_file(&fixture.calls);
            calls.lines().count()
        };
        for count in [1, 96, 97, 250] {
            let units: Vec<String> = (0..count).map(|i| format!("unit-{i}.service")).collect();
            let units: Vec<&str> = units.iter().map(String::as_str).collect();
            let apps = [
                app("first", &units[..count / 2]),
                app("second", &units[count / 2..]),
            ];
            let samples = read_units(&apps).unwrap();
            assert_eq!(samples.len(), count);
            for (index, sample) in samples.iter().enumerate() {
                assert_eq!(sample.id, units[index]);
                assert_eq!(sample.counters, Some((index as u64, 0)));
            }
            assert_eq!(calls(), count.div_ceil(MAX_UNITS_PER_SHOW));
        }

        let apps = [app(
            "mixed",
            &[
                "unit-1.service",
                "--all.service",
                "a b.service",
                "t@.service",
                "unit-2.service",
            ],
        )];
        let samples = read_units(&apps).unwrap();
        let ids: Vec<&str> = samples.iter().map(|sample| sample.id.as_str()).collect();
        assert_eq!(ids, ["unit-1.service", "", "", "", "unit-2.service"]);
        let mut sampler = Sampler::default();
        assert!(sampler
            .record(&apps, &samples, Instant::now())
            .needs_accounting
            .is_empty());
        assert_eq!(sampler.baselines.len(), 2);

        fixture.command("systemctl", "printf 'Id=unit-1.service\\n'\n");
        let error = read_units(&apps).unwrap_err().to_string();
        assert_eq!(error, "systemctl show returned 1 of 2 units");
        fixture.command("systemctl", "echo refused >&2; exit 1\n");
        let error = read_units(&apps).unwrap_err().to_string();
        assert_eq!(error, "systemctl show failed: refused");
    }
}
