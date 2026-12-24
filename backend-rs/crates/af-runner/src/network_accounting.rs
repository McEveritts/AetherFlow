//! Turns on systemd IP accounting for managed units.
use super::*;
use futures::stream::{self, StreamExt};
use std::ffi::OsStr;
use std::future::Future;

const MAX_UNITS: usize = 256;
/// `systemctl set-property` takes one unit, so this many run side by side.
const MAX_PARALLEL_UNITS: usize = 16;
const SET_PROPERTY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkAccountingRequest {
    pub units: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkAccountingOutcome {
    pub enabled: Vec<String>,
    /// Unit name and the reason it was left unchanged.
    pub failed: Vec<(String, String)>,
}

/// systemd applies the property to the running unit without a restart. Setting it
/// again revives counters that a `daemon-reload` stopped. `--runtime` keeps it out
/// of /etc: a reboot clears it and the sampler asks again.
fn set_property_arguments(unit: &str) -> [String; 5] {
    [
        "set-property".into(),
        "--runtime".into(),
        "--".into(),
        unit.into(),
        "IPAccounting=yes".into(),
    ]
}

fn validate_unit(unit: &str) -> Result<(), String> {
    if !(unit.ends_with(".service") || unit.ends_with(".socket")) {
        return Err("only service and socket units support IP accounting".into());
    }
    if !is_managed_runner_systemd_unit(unit) {
        return Err("unmanaged systemd unit".into());
    }
    Ok(())
}

async fn set_ip_accounting(systemctl: &OsStr, unit: &str) -> Result<(), String> {
    let mut command = Command::new(systemctl);
    command.args(set_property_arguments(unit));
    match bounded_command::output(command, SET_PROPERTY_TIMEOUT, 16 * 1024).await {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Validates every unit before the first change, then runs `set` for the valid
/// ones. The outcome lists units in request order.
async fn enable_with<F, Fut>(units: &[String], set: F) -> NetworkAccountingOutcome
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let requests: Vec<_> = units
        .iter()
        .map(|unit| validate_unit(unit).map(|()| set(unit.clone())))
        .collect();
    // Unordered, so that one slow unit does not hold back the ones behind it.
    let mut results: Vec<_> = stream::iter(requests.into_iter().enumerate())
        .map(|(index, request)| async move {
            let result = match request {
                Ok(change) => change.await,
                Err(reason) => Err(reason),
            };
            (index, result)
        })
        .buffer_unordered(MAX_PARALLEL_UNITS)
        .collect()
        .await;
    results.sort_unstable_by_key(|(index, _)| *index);

    let mut outcome = NetworkAccountingOutcome::default();
    for (unit, (_, result)) in units.iter().zip(results) {
        match result {
            Ok(()) => outcome.enabled.push(unit.clone()),
            Err(reason) => outcome.failed.push((unit.clone(), reason)),
        }
    }
    outcome
}

async fn enable(units: &[String]) -> NetworkAccountingOutcome {
    enable_with(units, |unit| async move {
        set_ip_accounting(OsStr::new("systemctl"), &unit).await
    })
    .await
}

pub(crate) async fn handle_network_accounting(
    Json(req): Json<NetworkAccountingRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    if req.units.is_empty() || req.units.len() > MAX_UNITS {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: format!("expected 1 to {MAX_UNITS} units"),
            }),
        );
    }
    let outcome = enable(&req.units).await;
    (
        StatusCode::OK,
        Json(RunnerResponse {
            success: true,
            output: json!(outcome).to_string(),
            error: String::new(),
        }),
    )
}

pub async fn dispatch_network_accounting(
    units: Vec<String>,
) -> anyhow::Result<NetworkAccountingOutcome> {
    let timeout = Duration::from_secs(60);
    let request = NetworkAccountingRequest { units };
    let result =
        runner_client::post_runner_json("/v1/network-accounting", &request, timeout).await?;
    anyhow::ensure!(
        result.success,
        "runner network accounting error: {}",
        result.error
    );
    Ok(serde_json::from_str(&result.output)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_managed_service_and_socket_units_are_accepted() {
        assert_eq!(validate_unit("qbittorrent.service"), Ok(()));
        assert_eq!(validate_unit("librespeed.socket"), Ok(()));
        for unit in [
            "ssh.service",
            "qbittorrent",
            "scrutiny-collector.timer",
            "system.slice",
            "--force.service",
            "../qbittorrent.service",
        ] {
            assert!(validate_unit(unit).is_err(), "{unit}");
        }
    }

    #[tokio::test]
    async fn requests_must_name_a_bounded_number_of_units() {
        for units in [
            vec![],
            vec!["qbittorrent.service".to_string(); MAX_UNITS + 1],
        ] {
            let (status, _) =
                handle_network_accounting(Json(NetworkAccountingRequest { units })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn unmanaged_units_are_reported_without_running_systemctl() {
        let outcome = enable(&["ssh.service".to_string()]).await;
        assert!(outcome.enabled.is_empty());
        assert_eq!(
            outcome.failed,
            [(
                "ssh.service".to_string(),
                "unmanaged systemd unit".to_string()
            )]
        );
    }

    fn managed_units(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("syncthing@member{index}.service"))
            .collect()
    }

    /// Stands in for `systemctl`. The test never reaches the real one.
    #[cfg(unix)]
    struct SystemctlShim {
        root: PathBuf,
        program: PathBuf,
        calls: PathBuf,
    }

    #[cfg(unix)]
    impl SystemctlShim {
        fn new(body: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let root = env::temp_dir().join(format!("af-accounting-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            let program = root.join("systemctl");
            let calls = root.join("calls");
            let log = calls.display();
            fs::write(
                &program,
                format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\n{body}"),
            )
            .unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                root,
                program,
                calls,
            }
        }

        async fn enable(&self, units: &[String]) -> NetworkAccountingOutcome {
            enable_with(units, |unit| async move {
                set_ip_accounting(self.program.as_os_str(), &unit).await
            })
            .await
        }

        fn calls(&self) -> Vec<String> {
            let calls = fs::read_to_string(&self.calls).unwrap_or_default();
            calls.lines().map(str::to_string).collect()
        }
    }

    #[cfg(unix)]
    impl Drop for SystemctlShim {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn units_change_side_by_side_up_to_the_limit_and_keep_request_order() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let units = managed_units(MAX_PARALLEL_UNITS * 3 + 1);
        let (running, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let (running, peak) = (&running, &peak);
        let outcome = enable_with(&units, |unit| async move {
            peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            // Later units of a round finish first.
            let index: u64 = unit["syncthing@member".len()..unit.len() - ".service".len()]
                .parse()
                .unwrap();
            tokio::time::sleep(Duration::from_millis(20 - index % 16)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert_eq!(outcome.enabled, units);
        assert!(outcome.failed.is_empty());
        assert_eq!(peak.load(Ordering::SeqCst), MAX_PARALLEL_UNITS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refused_and_failed_units_are_reported_in_order_next_to_enabled_ones() {
        let shim = SystemctlShim::new(
            "case \"$4\" in syncthing@member1.service) echo 'Unit not loaded.' >&2; exit 1;; esac\n",
        );
        let units: Vec<String> = [
            "syncthing@member0.service",
            "ssh.service",
            "syncthing@member1.service",
            "scrutiny-collector.timer",
            "--force.service",
            "syncthing@member2.service",
        ]
        .map(String::from)
        .into();
        let outcome = shim.enable(&units).await;
        assert_eq!(outcome.enabled, [units[0].clone(), units[5].clone()]);
        let unmanaged = "unmanaged systemd unit".to_string();
        assert_eq!(
            outcome.failed,
            [
                (units[1].clone(), unmanaged.clone()),
                (units[2].clone(), "Unit not loaded.".to_string()),
                (
                    units[3].clone(),
                    "only service and socket units support IP accounting".to_string()
                ),
                (units[4].clone(), unmanaged),
            ]
        );
        let mut calls = shim.calls();
        calls.sort();
        assert_eq!(
            calls,
            [0, 1, 2].map(|index| format!(
                "set-property --runtime -- syncthing@member{index}.service IPAccounting=yes"
            ))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_over_the_capture_limit_is_a_failure() {
        let shim = SystemctlShim::new("head -c 20000 /dev/zero\n");
        let units = managed_units(1);
        let outcome = shim.enable(&units).await;
        assert!(outcome.enabled.is_empty());
        assert!(outcome.failed[0].1.contains("capture limit"));
    }

    /// Run with `-- --ignored --nocapture bench_2a_`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "benchmark"]
    async fn bench_2a_enable_64_units() {
        let shim = SystemctlShim::new("exec sleep 0.005\n");
        let units = managed_units(64);

        let started = std::time::Instant::now();
        let mut before_outcome = NetworkAccountingOutcome::default();
        for unit in &units {
            validate_unit(unit).unwrap();
            set_ip_accounting(shim.program.as_os_str(), unit)
                .await
                .unwrap();
            before_outcome.enabled.push(unit.clone());
        }
        let before = started.elapsed();

        let started = std::time::Instant::now();
        let after_outcome = shim.enable(&units).await;
        let after = started.elapsed();

        assert_eq!(after_outcome, before_outcome);
        println!(
            "network_accounting::enable, 64 units: BEFORE {before:.2?} (one at a time), \
             AFTER {after:.2?} ({MAX_PARALLEL_UNITS} at a time), {:.1}x",
            before.as_secs_f64() / after.as_secs_f64()
        );
        assert!(after < before);
    }
}
