//! Per-app network usage for the Dashboard.
use crate::auth::api_error;
use af_models::api_network::{AppTraffic, AppTrafficReport, AppTrafficStatus};
use af_services::network_usage::{AppRate, MeasurementStatus};
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rusqlite::Connection;
use std::collections::HashMap;

/// Midnight UTC of the first day in a window of `days` calendar days. The daily
/// transfer history uses the same window, so both cover the same period.
pub(crate) fn window_start(now: DateTime<Utc>, days: i64) -> i64 {
    (now.date_naive() - Duration::days(days - 1))
        .and_time(chrono::NaiveTime::MIN)
        .and_utc()
        .timestamp()
}

fn traffic_status(status: MeasurementStatus) -> AppTrafficStatus {
    match status {
        MeasurementStatus::Starting => AppTrafficStatus::Starting,
        MeasurementStatus::Active => AppTrafficStatus::Active,
        MeasurementStatus::Unsupported => AppTrafficStatus::Unsupported,
        MeasurementStatus::Unavailable => AppTrafficStatus::Unavailable,
        MeasurementStatus::Disabled => AppTrafficStatus::Disabled,
    }
}

fn app_traffic(
    usage: af_db::AppNetworkUsage,
    names: &HashMap<String, String>,
    rates: &HashMap<String, AppRate>,
) -> AppTraffic {
    let rate = rates.get(&usage.app_id);
    AppTraffic {
        name: names.get(&usage.app_id).unwrap_or(&usage.app_id).clone(),
        rx_bytes: usage.rx_bytes,
        tx_bytes: usage.tx_bytes,
        rx_bytes_sec: rate.map(|rate| rate.rx_bytes_per_sec),
        tx_bytes_sec: rate.map(|rate| rate.tx_bytes_per_sec),
        id: usage.app_id,
    }
}

fn usage_report(conn: &Connection, start: i64, days: i64) -> anyhow::Result<AppTrafficReport> {
    let usage = af_db::app_network_usage_since(conn, start)?;
    let first_hour = af_db::app_network_usage_first_hour(conn, start)?;
    let mut names: HashMap<String, String> = af_services::get_package_catalog()
        .unwrap_or_default()
        .into_iter()
        .map(|package| (package.name, package.label))
        .collect();
    names.extend(af_services::network_usage::app_names());
    let rates = af_services::network_usage::current_rates().unwrap_or_default();
    Ok(AppTrafficReport {
        days,
        status: traffic_status(af_services::network_usage::measurement_status()),
        measured_since: first_hour
            .and_then(|hour| DateTime::from_timestamp(hour, 0))
            .map(|hour| hour.to_rfc3339_opts(SecondsFormat::Secs, true)),
        apps: usage
            .into_iter()
            .map(|usage| app_traffic(usage, &names, &rates))
            .collect(),
    })
}

pub async fn get_app_network_usage(Query(query): Query<HashMap<String, String>>) -> Response {
    let days = query
        .get("days")
        .and_then(|days| days.parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(1, 90);
    let start = window_start(Utc::now(), days);
    let report =
        tokio::task::spawn_blocking(move || usage_report(&*af_db::get_read_conn()?, start, days))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|report| report);
    match report {
        Ok(report) => Json(report).into_response(),
        Err(error) => {
            tracing::warn!(%error, "app network usage unavailable");
            api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "APP_NETWORK_USAGE_UNAVAILABLE",
                "App network usage is temporarily unavailable",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_start_at_midnight_and_include_today() {
        let now = DateTime::parse_from_rfc3339("2026-12-22T15:30:00Z")
            .unwrap()
            .to_utc();
        let date = |start| DateTime::from_timestamp(start, 0).unwrap().to_rfc3339();
        assert_eq!(date(window_start(now, 1)), "2026-12-22T00:00:00+00:00");
        assert_eq!(date(window_start(now, 7)), "2026-12-16T00:00:00+00:00");
    }

    #[test]
    fn the_report_is_the_one_the_old_code_sent() {
        let usage = |id: &str| af_db::AppNetworkUsage {
            app_id: id.into(),
            rx_bytes: 5,
            tx_bytes: i64::MAX,
        };
        let names = HashMap::from([("jellyfin".to_string(), "Jellyfin".to_string())]);
        let rate = AppRate {
            rx_bytes_per_sec: 1.0,
            tx_bytes_per_sec: 0.25,
        };
        let rates = HashMap::from([("jellyfin".to_string(), rate)]);
        let old = |id: &str, name: &str, rate: Option<AppRate>| {
            json!({
                "name": name,
                "rx_bytes": 5,
                "tx_bytes": i64::MAX,
                "rx_bytes_sec": rate.map(|rate| rate.rx_bytes_per_sec),
                "tx_bytes_sec": rate.map(|rate| rate.tx_bytes_per_sec),
                "id": id,
            })
        };
        for status in [
            MeasurementStatus::Starting,
            MeasurementStatus::Active,
            MeasurementStatus::Unsupported,
            MeasurementStatus::Unavailable,
            MeasurementStatus::Disabled,
        ] {
            let report = AppTrafficReport {
                days: 30,
                status: traffic_status(status),
                measured_since: None,
                apps: ["jellyfin", "custom"]
                    .map(|id| app_traffic(usage(id), &names, &rates))
                    .into(),
            };
            assert_eq!(
                serde_json::to_value(report).unwrap(),
                json!({
                    "days": 30,
                    "status": status,
                    "measured_since": null,
                    "apps": [
                        old("jellyfin", "Jellyfin", Some(rate)),
                        old("custom", "custom", None),
                    ],
                })
            );
        }
    }
}
