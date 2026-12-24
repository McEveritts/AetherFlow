//! Decides when an alert rule speaks up: once when a problem starts, once when
//! it is over, and once in a while as long as it lasts.
//!
//! The state is stored on the rule's own row, so it survives a restart and goes
//! away with the rule.

use super::engine::{queue_notification, service_down_confirmed, CommittedRuleTrigger};
use super::rules::percentage_threshold;
use af_services::{NotificationRule, ServiceStatusItem};
use rusqlite::{params, OptionalExtension, Row};
use std::collections::HashMap;

/// A problem has to stay away this long before it is over.
pub(super) const RESOLVE_AFTER_SECS: i64 = 15 * 60;
/// CPU usage is a one-second sample, so it has to stay high before it counts.
pub(super) const CPU_ALERT_AFTER_SECS: i64 = 2 * 60;
const DEFAULT_REMINDER_HOURS: u32 = 24;

/// The state columns of `notification_rules`, as `AlertState::from_row` reads them.
pub(super) const STATE_COLUMNS: &str =
    "COALESCE(alert_reported, ''), alert_changing_since, last_triggered_at";

/// What a rule's condition looks like right now.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Reading {
    /// What is over the limit, each with its message.
    Problem(Vec<(String, String)>),
    /// Under the limit, but too close to it to call a problem over.
    Near,
    Clear(String),
    /// Nobody can tell, for example while a drive hangs.
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct AlertState {
    /// What has been reported and is not over yet. Empty when all is well.
    reported: Vec<String>,
    /// Since when the readings have contradicted `reported`.
    changing_since: Option<i64>,
    last_sent_at: Option<i64>,
}

/// What to tell people, with its message.
#[derive(Debug, Clone, PartialEq)]
enum Notice {
    Problem(String),
    Reminder(String),
    Resolved(String),
}

impl AlertState {
    pub(super) fn from_row(row: &Row<'_>, first: usize) -> rusqlite::Result<Self> {
        let reported: String = row.get(first)?;
        Ok(Self {
            reported: serde_json::from_str(&reported).unwrap_or_default(),
            changing_since: row.get(first + 1)?,
            last_sent_at: row.get(first + 2)?,
        })
    }

    /// The state after `reading`, and what to tell people about it.
    fn after(
        &self,
        reading: &Reading,
        alert_after_secs: i64,
        reminder_secs: Option<i64>,
        now: i64,
    ) -> (Self, Option<Notice>) {
        let mut next = self.clone();
        // A clock that was set back starts the wait again.
        let since = self.changing_since.filter(|at| *at <= now).unwrap_or(now);
        next.changing_since = None;
        let notice = match reading {
            Reading::Problem(problems) => {
                let messages: Vec<_> = problems.iter().map(|(_, m)| m.as_str()).collect();
                let message = messages.join("; ");
                let news = problems
                    .iter()
                    .any(|(what, _)| !self.reported.contains(what));
                if self.reported.is_empty() && now - since < alert_after_secs {
                    next.changing_since = Some(since);
                    None
                } else if news {
                    for (what, _) in problems {
                        if !next.reported.contains(what) {
                            next.reported.push(what.clone());
                        }
                    }
                    Some(Notice::Problem(message))
                } else {
                    let due = |every| {
                        self.last_sent_at
                            .is_none_or(|last| last > now || now - last >= every)
                    };
                    reminder_secs
                        .is_some_and(due)
                        .then_some(Notice::Reminder(message))
                }
            }
            Reading::Clear(message) if !self.reported.is_empty() => {
                if now - since < RESOLVE_AFTER_SECS {
                    next.changing_since = Some(since);
                    None
                } else {
                    next.reported.clear();
                    Some(Notice::Resolved(message.clone()))
                }
            }
            Reading::Near => {
                next.changing_since = self.changing_since;
                None
            }
            // Time nobody could see does not count, so a wait starts again.
            Reading::Clear(_) | Reading::Unknown => None,
        };
        if notice.is_some() {
            next.last_sent_at = Some(now);
        }
        (next, notice)
    }
}

fn alert_after_secs(rule: &NotificationRule) -> i64 {
    if rule.condition_type == "cpu_usage" {
        CPU_ALERT_AFTER_SECS
    } else {
        0
    }
}

/// `AETHERFLOW_ALERT_REMINDER_HOURS`, one day by default. 0 turns reminders off.
pub(super) fn reminder_secs() -> Option<i64> {
    let hours = std::env::var("AETHERFLOW_ALERT_REMINDER_HOURS")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(DEFAULT_REMINDER_HOURS);
    (hours > 0).then(|| i64::from(hours) * 60 * 60)
}

/// `metrics` and `services` are `None` while they cannot be read.
pub(super) fn read_condition(
    rule: &NotificationRule,
    metrics: Option<&af_models::SystemMetrics>,
    services: Option<&HashMap<String, ServiceStatusItem>>,
) -> Reading {
    let reading = if rule.condition_type == "service_down" {
        read_service(rule.condition_value.trim(), services)
    } else {
        metrics.and_then(|metrics| read_usage(rule, metrics))
    };
    reading.unwrap_or(Reading::Unknown)
}

fn read_service(
    target: &str,
    services: Option<&HashMap<String, ServiceStatusItem>>,
) -> Option<Reading> {
    if services.is_none() || target.is_empty() {
        return None;
    }
    Some(if service_down_confirmed(services, target) {
        let message = format!("Service {target} is down");
        Reading::Problem(vec![(target.to_string(), message)])
    } else {
        Reading::Clear(format!("Service {target} is running again"))
    })
}

fn read_usage(rule: &NotificationRule, metrics: &af_models::SystemMetrics) -> Option<Reading> {
    let limit = rule.condition_value.trim();
    match rule.condition_type.as_str() {
        "disk_usage" => {
            let disks = metrics.disks.iter().map(|disk| {
                let message = format!(
                    "Disk {} is at {:.1}% usage",
                    disk.mount_point, disk.used_pct
                );
                (disk.mount_point.clone(), message, disk.used_pct)
            });
            usage_reading(disks.collect(), limit, "All disks are below the")
        }
        "cpu_usage" => {
            let message = format!("CPU usage is at {:.1}%", metrics.cpu_usage);
            let cpu = ("cpu".to_string(), message.clone(), metrics.cpu_usage);
            usage_reading(vec![cpu], limit, &format!("{message}, below the"))
        }
        "memory_usage" => {
            let total = *metrics.memory.get("total").filter(|total| **total > 0.0)?;
            let used = metrics.memory.get("used").copied().unwrap_or(0.0);
            let pct = (used / total) * 100.0;
            let message = format!("Memory usage is at {pct:.1}%");
            let memory = ("memory".to_string(), message.clone(), pct);
            usage_reading(vec![memory], limit, &format!("{message}, below the"))
        }
        _ => None,
    }
}

/// `usages` holds what is measured, its message and its percentage.
fn usage_reading(
    usages: Vec<(String, String, f64)>,
    limit: &str,
    clear_message: &str,
) -> Option<Reading> {
    let threshold = percentage_threshold(limit).ok()?;
    let highest = usages.iter().map(|usage| usage.2).reduce(f64::max)?;
    // A value that moves around the limit has to drop clearly below it.
    let margin = (threshold / 10.0).min(2.0);
    Some(if highest >= threshold {
        let over = usages.into_iter().filter(|usage| usage.2 >= threshold);
        Reading::Problem(over.map(|(what, message, _)| (what, message)).collect())
    } else if highest > threshold - margin {
        Reading::Near
    } else {
        Reading::Clear(format!("{clear_message} {limit}% limit"))
    })
}

/// Whether `reading` leaves nothing to store or send, so the single database
/// writer can be left alone.
pub(super) fn is_settled(
    rule: &NotificationRule,
    state: &AlertState,
    reading: &Reading,
    reminder_secs: Option<i64>,
    now: i64,
) -> bool {
    state.after(reading, alert_after_secs(rule), reminder_secs, now) == (state.clone(), None)
}

/// Stores the new state together with the notification it causes, if any.
pub(super) fn apply_reading(
    conn: &rusqlite::Connection,
    rule: &NotificationRule,
    reading: &Reading,
    reminder_secs: Option<i64>,
    now: i64,
) -> anyhow::Result<Option<CommittedRuleTrigger>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    // The rule may have been edited, disabled or deleted since it was read.
    let state = tx
        .query_row(
            &format!(
                "SELECT {STATE_COLUMNS} FROM notification_rules
                 WHERE id = ?1 AND COALESCE(enabled, 1) != 0
                   AND condition_type = ?2 AND condition_value = ?3"
            ),
            params![rule.id, rule.condition_type, rule.condition_value],
            |row| AlertState::from_row(row, 0),
        )
        .optional()?;
    let Some(state) = state else {
        return Ok(None);
    };
    let (next, notice) = state.after(reading, alert_after_secs(rule), reminder_secs, now);
    let reported = if next.reported.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&next.reported)?)
    };
    tx.execute(
        "UPDATE notification_rules
         SET alert_reported = ?1, alert_changing_since = ?2, last_triggered_at = ?3
         WHERE id = ?4",
        params![reported, next.changing_since, next.last_sent_at, rule.id],
    )?;
    let committed = match notice {
        None => None,
        Some(notice) => {
            let (level, title, message) = match notice {
                Notice::Problem(message) => (rule.level.as_str(), rule.name.clone(), message),
                Notice::Reminder(message) => {
                    let title = format!("Reminder: {}", rule.name);
                    (rule.level.as_str(), title, message)
                }
                Notice::Resolved(message) => {
                    ("success", format!("Resolved: {}", rule.name), message)
                }
            };
            Some(queue_notification(&tx, level, &title, &message, now)?)
        }
    };
    tx.commit()?;
    Ok(committed)
}

/// Forgets a reported problem when an edit changes what the rule watches or
/// switches it on or off. Call it before the edit, in the same transaction.
pub(super) fn reset_if_condition_changes(
    conn: &rusqlite::Connection,
    rule_id: i64,
    condition_type: Option<&str>,
    condition_value: Option<&str>,
    enabled: Option<bool>,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE notification_rules
         SET alert_reported = NULL, alert_changing_since = NULL
         WHERE id = ?1
           AND (condition_type != COALESCE(?2, condition_type)
                OR condition_value != COALESCE(?3, condition_value)
                OR COALESCE(enabled, 1) != COALESCE(?4, enabled, 1))",
        params![rule_id, condition_type, condition_value, enabled],
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::durable_notification_test_db;
    use super::*;

    const DAY: i64 = 24 * 60 * 60;
    /// The engine checks every rule this often.
    const TICK: i64 = 30;

    fn metrics(cpu: f64, disks: &[(&str, f64)]) -> af_models::SystemMetrics {
        af_models::SystemMetrics {
            cpu_usage: cpu,
            disks: disks
                .iter()
                .map(|(mount_point, used_pct)| af_models::DiskPartition {
                    mount_point: mount_point.to_string(),
                    used_pct: *used_pct,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn add_rule(
        conn: &rusqlite::Connection,
        condition_type: &str,
        value: &str,
    ) -> NotificationRule {
        conn.execute(
            "INSERT INTO notification_rules (name, condition_type, condition_value, level)
             VALUES ('Rule', ?1, ?2, 'critical')",
            params![condition_type, value],
        )
        .unwrap();
        NotificationRule {
            id: conn.last_insert_rowid(),
            name: "Rule".into(),
            condition_type: condition_type.into(),
            condition_value: value.into(),
            level: "critical".into(),
            enabled: true,
            created_at: String::new(),
        }
    }

    /// One engine check with daily reminders. Returns the title of what was sent.
    fn check(
        conn: &rusqlite::Connection,
        rule: &NotificationRule,
        metrics: &af_models::SystemMetrics,
        now: i64,
    ) -> Option<String> {
        let reading = read_condition(rule, Some(metrics), None);
        apply_reading(conn, rule, &reading, Some(DAY), now)
            .unwrap()
            .map(|sent| sent.notification.title)
    }

    #[test]
    fn a_long_problem_sends_one_alert_a_daily_reminder_and_one_resolved() {
        let conn = durable_notification_test_db();
        conn.execute_batch(
            "INSERT INTO notification_channels (name, type, config) VALUES ('Hook', 'webhook', '{}')",
        )
        .unwrap();
        let rule = add_rule(&conn, "disk_usage", "90");
        let mut sent = Vec::new();
        for now in (0..4 * DAY).step_by(TICK as usize) {
            // Over the limit for two and a half days.
            let used = if now < 2 * DAY + DAY / 2 { 95.0 } else { 40.0 };
            if let Some(title) = check(&conn, &rule, &metrics(0.0, &[("/", used)]), now) {
                sent.push((now, title));
            }
        }
        let expected = [
            (0, "Rule"),
            (DAY, "Reminder: Rule"),
            (2 * DAY, "Reminder: Rule"),
            (2 * DAY + DAY / 2 + RESOLVE_AFTER_SECS, "Resolved: Rule"),
        ]
        .map(|(at, title)| (at, title.to_string()));
        assert_eq!(sent, expected);

        // The channels hear exactly what the dashboard shows.
        let rows: Vec<(String, String)> = conn
            .prepare(
                "SELECT n.level, n.message FROM notifications n
                 JOIN notification_delivery_log d ON d.notification_id = n.id ORDER BY n.id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].0, "critical");
        assert_eq!(rows[0].1, "Disk / is at 95.0% usage");
        assert_eq!(rows[3].0, "success");
        assert_eq!(rows[3].1, "All disks are below the 90% limit");
    }

    #[test]
    fn a_value_around_the_limit_does_not_flap() {
        let conn = durable_notification_test_db();
        let disk = add_rule(&conn, "disk_usage", "90");
        let cpu = add_rule(&conn, "cpu_usage", "90");
        let (mut disk_sent, mut cpu_sent) = (Vec::new(), Vec::new());
        for tick in 0..DAY / TICK {
            let now = tick * TICK;
            // The disk moves slowly, an hour on each side. The CPU jumps far
            // down and back within minutes.
            let used = if (now / 3600) % 2 == 0 { 90.2 } else { 89.7 };
            let busy = if tick % 20 < 10 { 99.0 } else { 20.0 };
            let metrics = metrics(busy, &[("/", used)]);
            disk_sent.extend(check(&conn, &disk, &metrics, now));
            cpu_sent.extend(check(&conn, &cpu, &metrics, now));
        }
        assert_eq!(disk_sent, ["Rule"]);
        assert_eq!(cpu_sent, ["Rule"]);
    }

    #[test]
    fn short_cpu_spikes_are_not_a_problem() {
        let conn = durable_notification_test_db();
        let rule = add_rule(&conn, "cpu_usage", "90");
        for tick in 0..DAY / TICK {
            let busy = if tick % 40 == 0 { 100.0 } else { 20.0 };
            assert_eq!(check(&conn, &rule, &metrics(busy, &[]), tick * TICK), None);
        }
        let high = metrics(100.0, &[]);
        assert_eq!(check(&conn, &rule, &high, DAY), None);
        assert_eq!(
            check(&conn, &rule, &high, DAY + CPU_ALERT_AFTER_SECS - 1),
            None
        );
        assert_eq!(
            check(&conn, &rule, &high, DAY + CPU_ALERT_AFTER_SECS).as_deref(),
            Some("Rule")
        );
    }

    #[test]
    fn a_second_full_disk_is_reported_while_the_first_still_is() {
        let conn = durable_notification_test_db();
        let rule = add_rule(&conn, "disk_usage", "90");
        let first = metrics(0.0, &[("/", 95.0), ("/mnt", 50.0)]);
        let both = metrics(0.0, &[("/", 95.0), ("/mnt", 91.0)]);
        assert!(check(&conn, &rule, &first, 0).is_some());
        assert!(check(&conn, &rule, &first, TICK).is_none());
        assert!(check(&conn, &rule, &both, 2 * TICK).is_some());
        assert!(check(&conn, &rule, &both, 3 * TICK).is_none());
        let message: String = conn
            .query_row(
                "SELECT message FROM notifications ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            message,
            "Disk / is at 95.0% usage; Disk /mnt is at 91.0% usage"
        );
        // One of them moving around its limit stays quiet.
        assert!(check(&conn, &rule, &first, 4 * TICK).is_none());
        assert!(check(&conn, &rule, &both, 5 * TICK).is_none());
    }

    #[test]
    fn a_hanging_drive_does_not_end_a_problem() {
        let conn = durable_notification_test_db();
        let rule = add_rule(&conn, "disk_usage", "90");
        let at = |reading: &Reading, now| {
            apply_reading(&conn, &rule, reading, Some(DAY), now)
                .unwrap()
                .map(|sent| sent.notification.title)
        };
        let paused = read_condition(&rule, None, None);
        assert_eq!(paused, Reading::Unknown);
        let full = Reading::Problem(vec![("/".into(), "full".into())]);
        let fine = Reading::Clear("fine".into());

        assert!(at(&full, 0).is_some());
        assert_eq!(at(&paused, TICK), None);
        assert_eq!(at(&paused, 2 * DAY), None, "no reminder without a reading");
        // Fine for a moment, then an hour without a reading.
        assert_eq!(at(&fine, 2 * DAY + TICK), None);
        assert_eq!(at(&paused, 2 * DAY + 2 * TICK), None);
        let back = 2 * DAY + 3600;
        assert_eq!(at(&fine, back), None, "the pause does not count as fine");
        assert_eq!(at(&fine, back + RESOLVE_AFTER_SECS - 1), None);
        assert_eq!(
            at(&fine, back + RESOLVE_AFTER_SECS).as_deref(),
            Some("Resolved: Rule")
        );
    }

    #[test]
    fn conditions_are_read_with_a_margin_below_the_limit() {
        let conn = durable_notification_test_db();
        let disk = add_rule(&conn, "disk_usage", "90");
        let service = add_rule(&conn, "service_down", "netdata");
        let read = |used| read_condition(&disk, Some(&metrics(0.0, &[("/", used)])), None);
        assert!(matches!(read(90.0), Reading::Problem(_)));
        assert_eq!(read(89.9), Reading::Near);
        assert_eq!(read(88.1), Reading::Near);
        assert!(matches!(read(88.0), Reading::Clear(_)));
        let no_disks = metrics(0.0, &[]);
        assert_eq!(
            read_condition(&disk, Some(&no_disks), None),
            Reading::Unknown
        );

        // A service rule does not need the metrics.
        let running = HashMap::from([(
            "netdata".to_string(),
            ServiceStatusItem {
                status: "running".into(),
                ..Default::default()
            },
        )]);
        let down = read_condition(&service, None, Some(&HashMap::new()));
        let up = read_condition(&service, None, Some(&running));
        assert!(matches!(down, Reading::Problem(_)));
        assert!(matches!(up, Reading::Clear(_)));
        assert_eq!(read_condition(&service, None, None), Reading::Unknown);
    }

    #[test]
    fn reminders_can_be_turned_off_and_survive_a_clock_change() {
        let state = AlertState {
            reported: vec!["/".into()],
            changing_since: None,
            last_sent_at: Some(10 * DAY),
        };
        let problem = Reading::Problem(vec![("/".into(), "full".into())]);
        let notice = |reminder, now| state.after(&problem, 0, reminder, now).1;
        let reminder = Some(Notice::Reminder("full".into()));
        assert_eq!(notice(Some(DAY), 11 * DAY - 1), None);
        assert_eq!(notice(Some(DAY), 11 * DAY), reminder);
        assert_eq!(notice(None, 100 * DAY), None);
        // The clock was set back, so the last reminder is in the future.
        assert_eq!(notice(Some(DAY), DAY), reminder);
    }

    #[test]
    fn existing_rules_survive_the_upgrade() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notification_rules (
                id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                condition_type TEXT NOT NULL, condition_value TEXT NOT NULL,
                level TEXT DEFAULT 'warning', enabled BOOLEAN DEFAULT 1,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP, last_triggered_at INTEGER
             );
             INSERT INTO notification_rules (name, condition_type, condition_value, last_triggered_at)
             VALUES ('Old', 'disk_usage', '90', 1000);",
        )
        .unwrap();
        for _ in 0..2 {
            af_db::ensure_notification_schema_invariants(&conn).unwrap();
        }
        let (name, state) = conn
            .query_row(
                &format!("SELECT name, {STATE_COLUMNS} FROM notification_rules"),
                [],
                |row| Ok((row.get::<_, String>(0)?, AlertState::from_row(row, 1)?)),
            )
            .unwrap();
        assert_eq!(name, "Old");
        let expected = AlertState {
            last_sent_at: Some(1000),
            ..Default::default()
        };
        assert_eq!(state, expected);
    }
}
