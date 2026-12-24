use super::*;

static TEST_ENV_MUTEX: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

mod backup_alerts;
mod discovery_and_pagination;
mod health_and_probes;
mod mediaflow_and_backup;
mod mediaflow_crash;
mod provenance_and_channels;
mod update_checker_regressions;
