//! Turns on systemd IP accounting for managed units.
use super::*;

const MAX_UNITS: usize = 256;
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
fn set_property_arguments(unit: &str) -> [String; 4] {
    [
        "set-property".into(),
        "--runtime".into(),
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

async fn enable(units: &[String]) -> NetworkAccountingOutcome {
    let mut outcome = NetworkAccountingOutcome::default();
    for unit in units {
        let result = match validate_unit(unit) {
            Err(reason) => Err(reason),
            Ok(()) => {
                let mut command = Command::new("systemctl");
                command.args(set_property_arguments(unit));
                match bounded_command::output(command, SET_PROPERTY_TIMEOUT, 16 * 1024).await {
                    Ok(output) if output.status.success() => Ok(()),
                    Ok(output) => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
                    Err(error) => Err(error.to_string()),
                }
            }
        };
        match result {
            Ok(()) => outcome.enabled.push(unit.clone()),
            Err(reason) => outcome.failed.push((unit.clone(), reason)),
        }
    }
    outcome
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
}
