//! Every message the server sends over a live socket.
//!
//! This is the only list. The server cannot send anything else, because its
//! broadcast takes a [`LiveEvent`]. The dashboard matches on every variant, so
//! it does not compile until a new one is handled.

use crate::api_notifications::{Notification, PendingActionsTotal};
use crate::api_services::{LogStreamEntry, ServiceInventory, TelemetryUpdate};
use crate::{PackageProgressEvent, SystemMetrics};
use serde::{Deserialize, Serialize};

/// The server fills [`LiveEvent::Metrics`] with borrowed data, which is why its
/// two parts are generic. Everywhere else the defaults apply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum LiveEvent<System = SystemMetrics, Services = ServiceInventory> {
    /// Sent about once a second.
    #[serde(rename = "METRICS_UPDATE")]
    Metrics {
        data: Box<TelemetryUpdate<System, Services>>,
    },
    /// One log line. Only the log socket sends it.
    #[serde(rename = "LOG_ENTRY")]
    LogEntry { data: LogStreamEntry },
    /// An alert rule raised a notification.
    #[serde(rename = "NOTIFICATION")]
    Notification { data: Notification },
    /// One step or the end of a package job. Its fields are not under `data`.
    #[serde(rename = "package:progress")]
    PackageProgress(PackageProgressEvent),
    /// The number of actions waiting for approval changed.
    ///
    /// Older dashboards add one for every `ACTION_QUEUED`, so that name must not
    /// come back for a message that carries a total.
    #[serde(rename = "PENDING_ACTIONS")]
    PendingActions { data: PendingActionsTotal },
    /// A message from a newer server, or the answer to a ping. Never sent.
    #[serde(other, skip_serializing)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_services::ServicesUpdate;
    use serde_json::{from_str, from_value, json, to_value};

    #[test]
    fn events_keep_their_wire_format() {
        let progress = PackageProgressEvent {
            package_id: "sonarr".into(),
            job_id: "job-1".into(),
            action: "update".into(),
            status: "updating".into(),
            progress: 40,
            line: "Downloading".into(),
            started_at: "2026-12-01T10:00:00Z".into(),
            ..Default::default()
        };
        for wire in [
            json!({"type": "LOG_ENTRY", "data": {
                "timestamp": "2026-12-01T10:00:00+0000", "source": "journald", "unit": "sonarr",
                "priority": "info", "message": "ready", "hostname": "media",
            }}),
            json!({"type": "NOTIFICATION", "data": {
                "id": 3, "level": "warning", "title": "Disk", "message": "90%", "read": false,
                "created_at": "2026-12-01T10:00:00Z",
            }}),
            json!({
                "type": "package:progress", "package_id": "sonarr", "job_id": "job-1",
                "action": "update", "status": "updating", "progress": 40, "line": "Downloading",
                "started_at": "2026-12-01T10:00:00Z",
            }),
            json!({"type": "PENDING_ACTIONS", "data": {"total": 2}}),
        ] {
            let event: LiveEvent = from_value(wire.clone()).unwrap();
            assert_ne!(event, LiveEvent::Unknown, "{wire}");
            assert_eq!(to_value(&event).unwrap(), wire);
        }
        // The end of a job carries more than one of its steps.
        let finished = PackageProgressEvent {
            finished_at: Some("2026-12-01T10:01:00Z".into()),
            expected_target_version: Some("4.1".into()),
            achieved_version: Some("4.1".into()),
            ..progress
        };
        let wire = to_value(LiveEvent::<SystemMetrics>::PackageProgress(finished)).unwrap();
        assert_eq!(wire["finished_at"], "2026-12-01T10:01:00Z");
        assert_eq!(wire["expected_target_version"], "4.1");
        assert_eq!(wire["achieved_version"], "4.1");
    }

    /// Serde keeps the whole message aside while it looks for `type`. That must not turn
    /// a missing list into null, because the two mean different things.
    #[test]
    fn a_metrics_update_tells_missing_refused_and_empty_services_apart() {
        let system = SystemMetrics {
            cpu_usage: 12.5,
            ..Default::default()
        };
        for (services, data) in [
            (ServicesUpdate::Unchanged, json!({"system": system})),
            (
                ServicesUpdate::NotAllowed,
                json!({"system": system, "services": null}),
            ),
            (
                ServicesUpdate::List(ServiceInventory::new()),
                json!({"system": system, "services": {}}),
            ),
        ] {
            let wire = json!({"type": "METRICS_UPDATE", "data": data});
            let event = LiveEvent::Metrics {
                data: Box::new(TelemetryUpdate {
                    system: system.clone(),
                    services,
                }),
            };
            assert_eq!(to_value(&event).unwrap(), wire);
            assert_eq!(from_str::<LiveEvent>(&wire.to_string()).unwrap(), event);
        }
    }

    #[test]
    fn a_message_from_another_release_is_unknown_and_not_an_error() {
        for wire in [
            json!({"type": "PONG"}),
            json!({"type": "ACTION_QUEUED", "data": [1]}),
            json!({"type": "NEW_IN_V9", "data": {"system": 7}}),
        ] {
            assert_eq!(from_value::<LiveEvent>(wire).unwrap(), LiveEvent::Unknown);
        }
        // A server that calls the metrics something else must not read as an idle host.
        let renamed = json!({"type": "METRICS_UPDATE", "data": {"metrics": {}, "services": {}}});
        assert!(from_value::<LiveEvent>(renamed).is_err());
        assert!(to_value(LiveEvent::<SystemMetrics>::Unknown).is_err());
    }
}
