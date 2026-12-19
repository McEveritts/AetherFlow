use super::*;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use reqwest::header::HeaderValue;
use serde::de::DeserializeOwned;
use std::io::{BufRead, BufReader, Read};
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SystemStatus {
    app_name: String,
    version: String,
    branch: String,
}

#[derive(Deserialize)]
struct Update {
    version: String,
    #[serde(default)]
    latest: bool,
    #[serde(default)]
    installable: bool,
}

pub(super) struct Servarr {
    endpoint: Endpoint,
    status: SystemStatus,
}

struct Endpoint {
    port: u16,
    uid: u32,
    path: String,
    key: HeaderValue,
}

fn api_version(pkg: &Package) -> Option<&'static str> {
    let (repo, api) = match pkg.name.as_str() {
        "sonarr" => ("Sonarr/Sonarr", "v3"),
        "radarr" => ("Radarr/Radarr", "v3"),
        "lidarr" => ("Lidarr/Lidarr", "v1"),
        "prowlarr" => ("Prowlarr/Prowlarr", "v1"),
        _ => return None,
    };
    (matches!(pkg.update_source.as_str(), "github" | "github_release")
        && pkg.update_repo.eq_ignore_ascii_case(repo)
        && normalize_update_channel(&pkg.update_channel) == "stable"
        && normalize_update_channel(&pkg.selected_channel) == "stable"
        && normalize_update_channel(&pkg.installed_channel) == "stable"
        && pkg.active_channel_spec.is_none())
    .then_some(api)
}

fn release_version(version: &str) -> bool {
    (3..=4).contains(&version.split('.').count())
        && version
            .split('.')
            .all(|part| part.bytes().all(|b| b.is_ascii_digit()) && part.parse::<u32>().is_ok())
}

pub(super) fn valid_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 64
        && branch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

const PROC_NET_TCP_MAX_BYTES: u64 = 16 * 1024 * 1024;
const PEER_CONFIRM_TIMEOUT: Duration = Duration::from_millis(500);
const PEER_CONFIRM_INITIAL_POLL_INTERVAL: Duration = Duration::from_millis(1);
const PEER_CONFIRM_MAX_POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeerOwnerStatus {
    /// Connected server socket is ESTABLISHED, attached to a user socket (`inode != 0`),
    /// and owned by the expected UID.
    Confirmed,
    /// Definitively rejected: accepted ESTABLISHED server socket belongs to another UID,
    /// or neither `/proc/net/tcp` nor `/proc/net/tcp6` could be read.
    Rejected,
    /// Server socket is not yet visible, not yet ESTABLISHED (e.g. `03` SYN_RECV), or
    /// still waiting in the listener accept queue (`sk_socket == NULL`, so `inode == 0`).
    Pending,
}

fn classify_proc_net_tcp_line(
    line: &str,
    local: &str,
    remote: &str,
    expected_uid: u32,
) -> Option<PeerOwnerStatus> {
    let mut fields = line.split_ascii_whitespace().skip(1);
    if fields.next() != Some(local) || fields.next() != Some(remote) {
        return None;
    }
    if fields.next() != Some("01") {
        return Some(PeerOwnerStatus::Pending);
    }
    let row_uid = fields.nth(3).and_then(|s| s.parse::<u32>().ok())?;
    let inode = fields.nth(1).and_then(|s| s.parse::<u64>().ok())?;
    if inode == 0 {
        // Before the server calls `accept()`, Linux leaves `sk_socket` NULL and
        // reports `uid = 0, inode = 0` for the ESTABLISHED child socket in the
        // listener's accept queue.
        return Some(PeerOwnerStatus::Pending);
    }
    if row_uid == expected_uid {
        Some(PeerOwnerStatus::Confirmed)
    } else {
        Some(PeerOwnerStatus::Rejected)
    }
}

fn scan_proc_net_tcp_reader<R: Read>(
    reader: R,
    local: &str,
    remote: &str,
    uid: u32,
) -> PeerOwnerStatus {
    for line in BufReader::new(reader.take(PROC_NET_TCP_MAX_BYTES))
        .lines()
        .map_while(Result::ok)
    {
        match classify_proc_net_tcp_line(&line, local, remote, uid) {
            Some(PeerOwnerStatus::Confirmed) => return PeerOwnerStatus::Confirmed,
            Some(PeerOwnerStatus::Rejected) => return PeerOwnerStatus::Rejected,
            Some(PeerOwnerStatus::Pending) | None => {}
        }
    }
    PeerOwnerStatus::Pending
}

fn scan_peer_owner_once(targets: &[(&str, String, String)], uid: u32) -> PeerOwnerStatus {
    let mut opened_any = false;
    for (path, local, remote) in targets {
        let Ok(file) = fs::File::open(path) else {
            continue;
        };
        opened_any = true;
        match scan_proc_net_tcp_reader(file, local, remote, uid) {
            PeerOwnerStatus::Confirmed => return PeerOwnerStatus::Confirmed,
            PeerOwnerStatus::Rejected => return PeerOwnerStatus::Rejected,
            PeerOwnerStatus::Pending => {}
        }
    }
    if opened_any {
        PeerOwnerStatus::Pending
    } else {
        PeerOwnerStatus::Rejected
    }
}

// A stopped service's unprivileged port can be reused. Check the *connected*
// server socket (including IPv4-mapped IPv6) before giving it the app's key.
//
// `TcpStream::connect` returns once the client receives SYN-ACK and queues its
// final ACK, leaving two brief windows where `/proc/net/tcp{,6}` cannot yet
// report the server process's UID: before the kernel processes the final ACK
// (absent or `03` SYN_RECV), and after the handshake completes while the child
// socket waits in the listener accept queue (`01` ESTABLISHED with `uid = 0`,
// `inode = 0`). Poll within `budget` while pending, and reject immediately once
// an accepted (`inode != 0`) ESTABLISHED socket belongs to another UID.
fn peer_is_app(server: u16, client: u16, uid: u32, budget: Duration) -> bool {
    let loopback = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
    let mapped = u32::from_ne_bytes([0, 0, 255, 255]);
    let ipv4_addr = format!("{loopback:08X}");
    let ipv6_addr = format!("0000000000000000{mapped:08X}{loopback:08X}");
    let targets = [
        (
            "/proc/net/tcp",
            format!("{ipv4_addr}:{server:04X}"),
            format!("{ipv4_addr}:{client:04X}"),
        ),
        (
            "/proc/net/tcp6",
            format!("{ipv6_addr}:{server:04X}"),
            format!("{ipv6_addr}:{client:04X}"),
        ),
    ];

    let started = Instant::now();
    let mut poll_delay = PEER_CONFIRM_INITIAL_POLL_INTERVAL;
    loop {
        match scan_peer_owner_once(&targets, uid) {
            PeerOwnerStatus::Confirmed => return true,
            PeerOwnerStatus::Rejected => return false,
            PeerOwnerStatus::Pending => {}
        }
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(poll_delay.min(remaining));
        poll_delay = (poll_delay * 2).min(PEER_CONFIRM_MAX_POLL_INTERVAL);
    }
}

pub(super) const LOCAL_STATUS_TIMEOUT: Duration = Duration::from_secs(5);
// Servarr's `/api/{v1,v3}/update` endpoint synchronously fetches the upstream
// update feed over the network before responding, so it needs a network-class
// timeout rather than the 5s local status timeout.
pub(super) const UPDATE_FEED_TIMEOUT: Duration = Duration::from_secs(20);

impl Endpoint {
    async fn get_with_timeout<T: DeserializeOwned>(
        &self,
        route: &str,
        timeout: Duration,
    ) -> anyhow::Result<T> {
        let started = Instant::now();
        tokio::time::timeout(timeout, async {
            let stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?;
            let client_port = stream.local_addr()?.port();
            let (server, uid) = (self.port, self.uid);
            let peer_budget = PEER_CONFIRM_TIMEOUT.min(timeout.saturating_sub(started.elapsed()));
            anyhow::ensure!(
                tokio::task::spawn_blocking(move || {
                    peer_is_app(server, client_port, uid, peer_budget)
                })
                .await?,
                "App socket owner could not be confirmed"
            );
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            tokio::spawn(connection);
            let request = hyper::Request::get(format!("{}/{route}", self.path))
                .header("Host", format!("127.0.0.1:{}", self.port))
                .header("Connection", "close")
                .header("X-Api-Key", &self.key)
                .body(Empty::<Bytes>::new())?;
            let response = sender.send_request(request).await?;
            anyhow::ensure!(response.status().is_success(), "App update API unavailable");
            let body = Limited::new(response.into_body(), 1024 * 1024)
                .collect()
                .await
                .map_err(|_| anyhow::anyhow!("Invalid app update response body"))?
                .to_bytes();
            serde_json::from_slice(&body)
                .map_err(|_| anyhow::anyhow!("Invalid app update response"))
        })
        .await?
    }
}

impl Servarr {
    pub(super) async fn discover(pkg: &Package) -> anyhow::Result<Option<Self>> {
        let Some(api) = api_version(pkg) else {
            return Ok(None);
        };
        if resolve_configured_fs_root().is_some()
            || env::var("AETHERFLOW_CONFIG_ROOT")
                .is_ok_and(|v| !v.trim().is_empty() && v.trim() != "/")
        {
            return Ok(None);
        }
        // The installer assigns this directory to the dedicated service account.
        let dir = match tokio::fs::symlink_metadata(format!("/var/lib/{}", pkg.name)).await {
            Ok(dir) => dir,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(
            dir.is_dir() && dir.uid() != 0,
            "Unconfirmed app data directory"
        );
        let meta = if af_runner::is_runner_available() {
            af_runner::dispatch_app_meta(&pkg.name).await?
        } else {
            let app = pkg.name.clone();
            tokio::task::spawn_blocking(move || crate::mutators::get_app_runtime_meta(&app)).await?
        };
        Self::connect(&pkg.name, api, &meta, dir.uid())
            .await
            .map(Some)
    }

    pub(in crate::workers) async fn connect(
        app: &str,
        api: &str,
        meta: &af_models::AppRuntimeMeta,
        uid: u32,
    ) -> anyhow::Result<Self> {
        let port = u16::try_from(meta.configured_port)?;
        anyhow::ensure!(
            port != 0 && !meta.api_key.is_empty(),
            "App connection is not configured"
        );
        let base = af_models::app_metadata::validate_app_web_path(&meta.url_base)
            .map_err(anyhow::Error::msg)?;
        let mut key = HeaderValue::from_str(&meta.api_key)?;
        key.set_sensitive(true);
        let endpoint = Endpoint {
            port,
            uid,
            key,
            path: format!("{base}/api/{api}"),
        };
        let status: SystemStatus = endpoint
            .get_with_timeout("system/status", LOCAL_STATUS_TIMEOUT)
            .await?;
        anyhow::ensure!(
            status.app_name.eq_ignore_ascii_case(app)
                && release_version(&status.version)
                && valid_branch(&status.branch),
            "App identity, branch or version could not be confirmed"
        );
        Ok(Self { endpoint, status })
    }

    pub(super) fn version(&self) -> &str {
        &self.status.version
    }

    pub(super) fn source_key(&self, catalog_key: &str) -> String {
        format!("servarr:{catalog_key}|{}", self.status.branch)
    }

    pub(in crate::workers) async fn latest(
        &self,
        github: &reqwest::Client,
        github_base: &str,
        repo: &str,
    ) -> anyhow::Result<(String, String, String)> {
        let updates: Vec<Update> = self
            .endpoint
            .get_with_timeout("update", UPDATE_FEED_TIMEOUT)
            .await?;
        let mut latest = updates.into_iter().filter(|update| update.latest);
        let update = latest
            .next()
            .ok_or_else(|| anyhow::anyhow!("App has no latest release"))?;
        anyhow::ensure!(
            latest.next().is_none() && release_version(&update.version),
            "Unconfirmed branch release"
        );
        let release_url = if is_remote_version_newer(self.version(), &update.version) {
            anyhow::ensure!(
                update.installable,
                "App reports the branch update cannot be installed"
            );
            super::upstream::confirm_servarr_archive(
                github,
                github_base,
                repo,
                &update.version,
                &self.status.branch,
            )
            .await?
        } else {
            String::new()
        };
        Ok((update.version, release_url, Utc::now().to_rfc3339()))
    }
}

/// Reconfirm branch identity at admission so changing branch invalidates a saved target.
pub async fn current_package_update_source_key(github_base: &str, pkg: &Package) -> String {
    let catalog_key = canonical_update_source_key(github_base, pkg);
    match Servarr::discover(pkg).await {
        Ok(Some(app)) => app.source_key(&catalog_key),
        Ok(None) => catalog_key,
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::get, Json, Router};
    use serde_json::json;

    #[tokio::test]
    async fn branch_check_uses_authenticated_gets_and_exact_managed_archive() {
        let meta_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let meta = af_models::AppRuntimeMeta {
            configured_port: meta_listener.local_addr().unwrap().port().into(),
            url_base: "/music".into(),
            api_key: "test-value".into(),
            ..Default::default()
        };
        let router = Router::new()
            .route("/music/api/v1/system/status", get(|headers: HeaderMap| async move {
                assert_eq!(headers["x-api-key"], "test-value");
                Json(json!({"appName":"Lidarr","version":"2.1.0.7","branch":"develop"}))
            }))
            .route("/music/api/v1/update", get(|headers: HeaderMap| async move {
                assert_eq!(headers["x-api-key"], "test-value");
                Json(json!([{"version":"2.1.0.7","installed":true}, {"version":"2.1.0.8","latest":true,"installable":true}]))
            }));
        let server = tokio::spawn(async move { axum::serve(meta_listener, router).await.unwrap() });
        let uid = unsafe { libc::geteuid() };
        assert!(Servarr::connect("lidarr", "v1", &meta, uid.wrapping_add(1))
            .await
            .is_err());
        let app = Servarr::connect("lidarr", "v1", &meta, uid).await.unwrap();
        assert_eq!(app.version(), "2.1.0.7");
        assert!(app.source_key("catalog").ends_with("|develop"));

        let github_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let github_base = format!("http://{}", github_listener.local_addr().unwrap());
        let router = Router::new().route("/repos/Lidarr/Lidarr/releases/tags/v2.1.0.8", get(|headers: HeaderMap| async move {
            assert!(!headers.contains_key("x-api-key"));
            let assets: Vec<_> = ["x64", "arm64", "arm"].into_iter().map(|arch| {
                let name = format!("Lidarr.develop.2.1.0.8.linux-core-{arch}.tar.gz");
                json!({"name":name,"browser_download_url":format!("https://github.com/Lidarr/Lidarr/releases/download/v2.1.0.8/{name}")})
            }).collect();
            Json(json!({"tag_name":"v2.1.0.8","assets":assets}))
        }));
        let github_server =
            tokio::spawn(async move { axum::serve(github_listener, router).await.unwrap() });
        let github = reqwest::Client::builder().no_proxy().build().unwrap();
        let (latest, url, _) = app
            .latest(&github, &github_base, "Lidarr/Lidarr")
            .await
            .unwrap();
        assert_eq!(latest, "2.1.0.8");
        assert!(url.ends_with("/releases/tag/v2.1.0.8"));
        assert!(super::super::upstream::confirm_servarr_archive(
            &github,
            &github_base,
            "Lidarr/Lidarr",
            "2.1.0.8",
            "master"
        )
        .await
        .is_err());
        server.abort();
        github_server.abort();
    }

    #[tokio::test]
    async fn servarr_discover_never_overrides_nightly_channel() {
        // Positive baseline: stable sonarr with matching repo resolves api_version.
        let stable_sonarr = Package {
            name: "sonarr".into(),
            update_source: "github".into(),
            update_repo: "Sonarr/Sonarr".into(),
            update_channel: "stable".into(),
            selected_channel: "stable".into(),
            installed_channel: "stable".into(),
            ..Default::default()
        };
        assert_eq!(api_version(&stable_sonarr), Some("v3"));

        for mut pkg in [
            Package {
                name: "sonarr".into(),
                update_repo: "Sonarr/Sonarr".into(),
                update_channel: "nightly".into(),
                ..Default::default()
            },
            Package {
                name: "radarr".into(),
                update_repo: "Radarr/Radarr".into(),
                selected_channel: "nightly".into(),
                ..Default::default()
            },
            Package {
                name: "prowlarr".into(),
                update_repo: "Prowlarr/Prowlarr".into(),
                installed_channel: "nightly".into(),
                ..Default::default()
            },
            Package {
                name: "lidarr".into(),
                update_repo: "Lidarr/Lidarr".into(),
                active_channel_spec: Some(af_models::PackageChannelSpec {
                    label: "Nightly".into(),
                    version_scheme: "semver".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ] {
            pkg.update_source = "github".into();
            assert_eq!(
                api_version(&pkg),
                None,
                "api_version must return None for nightly {}",
                pkg.name
            );
            let discovered = Servarr::discover(&pkg)
                .await
                .expect("nightly skip must return Ok(None)");
            assert!(
                discovered.is_none(),
                "servarr local-API probe must not override nightly for {}",
                pkg.name
            );
        }
    }

    #[test]
    fn scan_proc_net_tcp_distinguishes_pending_confirmed_and_rejected_rows() {
        let local4 = "0100007F:A6F5";
        let remote4 = "0100007F:BD92";
        let header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

        // Absent 4-tuple -> Pending
        assert_eq!(
            scan_proc_net_tcp_reader(header.as_bytes(), local4, remote4, 1000),
            PeerOwnerStatus::Pending
        );

        // Pre-ESTABLISHED request socket (03 = TCP_SYN_RECV) -> Pending
        let syn_recv = format!(
            "{header}  10: {local4} {remote4} 03 00000000:00000000 01:00000019 00000000     0        0 0 1 0000000000000000\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(syn_recv.as_bytes(), local4, remote4, 1000),
            PeerOwnerStatus::Pending
        );

        // ESTABLISHED child socket waiting in accept queue (uid=0, inode=0) -> Pending
        // for both non-root and root expected UIDs.
        let unaccepted = format!(
            "{header} 569: {local4} {remote4} 01 00000000:00000000 00:00000000 00000000     0        0 0 1 0000000069bf20c3 20 0 0 10 -1\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(unaccepted.as_bytes(), local4, remote4, 1000),
            PeerOwnerStatus::Pending
        );
        assert_eq!(
            scan_proc_net_tcp_reader(unaccepted.as_bytes(), local4, remote4, 0),
            PeerOwnerStatus::Pending
        );

        // Accepted ESTABLISHED socket owned by expected UID -> Confirmed
        let accepted = format!(
            "{header} 849: {local4} {remote4} 01 00000000:00000000 00:00000000 00000000  1000        0 120355350 1 000000006245feff 20 0 0 10 -1\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(accepted.as_bytes(), local4, remote4, 1000),
            PeerOwnerStatus::Confirmed
        );

        // Accepted ESTABLISHED socket owned by another UID -> Rejected immediately
        assert_eq!(
            scan_proc_net_tcp_reader(accepted.as_bytes(), local4, remote4, 1001),
            PeerOwnerStatus::Rejected
        );

        // Accepted ESTABLISHED root socket (uid=0, inode>0) -> Rejected for non-root
        let accepted_root = format!(
            "{header} 850: {local4} {remote4} 01 00000000:00000000 00:00000000 00000000     0        0 25171 1 000000006245feff 20 0 0 10 -1\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(accepted_root.as_bytes(), local4, remote4, 1000),
            PeerOwnerStatus::Rejected
        );

        // IPv4-mapped IPv6 row: unaccepted -> Pending, accepted -> Confirmed / Rejected
        let local6 = "0000000000000000FFFF00000100007F:9CA1";
        let remote6 = "0000000000000000FFFF00000100007F:968E";
        let unaccepted6 = format!(
            "{header}  56: {local6} {remote6} 01 00000000:00000000 00:00000000 00000000     0        0 0 1 000000005af7dfd8 20 0 0 10 -1\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(unaccepted6.as_bytes(), local6, remote6, 1000),
            PeerOwnerStatus::Pending
        );
        let accepted6 = format!(
            "{header}  56: {local6} {remote6} 01 00000000:00000000 00:00000000 00000000  1000        0 120306740 1 000000005af7dfd8 20 0 0 10 -1\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(accepted6.as_bytes(), local6, remote6, 1000),
            PeerOwnerStatus::Confirmed
        );
        assert_eq!(
            scan_proc_net_tcp_reader(accepted6.as_bytes(), local6, remote6, 1001),
            PeerOwnerStatus::Rejected
        );

        // Truncated row missing inode -> fails closed (Pending, never Confirmed)
        let truncated = format!(
            "{header}  57: {local4} {remote4} 01 00000000:00000000 00:00000000 00000000 1000 0\n"
        );
        assert_eq!(
            scan_proc_net_tcp_reader(truncated.as_bytes(), local4, remote4, 1000),
            PeerOwnerStatus::Pending
        );
    }

    #[tokio::test]
    async fn peer_confirm_handles_delayed_accept_and_fails_closed_without_leaking_key() {
        use tokio::io::AsyncReadExt;

        let uid = unsafe { libc::geteuid() };

        // 1. Delayed accept(): kernel finishes 3-way handshake immediately and leaves
        // the server child socket in ESTABLISHED with uid=0, inode=0 for 25ms before
        // axum calls accept(). Servarr::connect must poll and succeed once accepted.
        let delayed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let delayed_meta = af_models::AppRuntimeMeta {
            configured_port: delayed_listener.local_addr().unwrap().port().into(),
            url_base: "/music".into(),
            api_key: "delayed-accept-key".into(),
            ..Default::default()
        };
        let router = Router::new().route(
            "/music/api/v1/system/status",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["x-api-key"], "delayed-accept-key");
                Json(json!({"appName":"Lidarr","version":"2.1.0.7","branch":"develop"}))
            }),
        );
        let delayed_server = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            axum::serve(delayed_listener, router).await.unwrap();
        });
        let app = Servarr::connect("lidarr", "v1", &delayed_meta, uid)
            .await
            .expect("peer confirmation must wait through pre-accept backlog window");
        assert_eq!(app.version(), "2.1.0.7");
        delayed_server.abort();

        // 2. Wrong UID: must fail closed and never transmit HTTP bytes or X-Api-Key.
        let wrong_uid_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let wrong_uid_meta = af_models::AppRuntimeMeta {
            configured_port: wrong_uid_listener.local_addr().unwrap().port().into(),
            url_base: "/music".into(),
            api_key: "secret-must-not-leak".into(),
            ..Default::default()
        };
        let received_bytes = tokio::spawn(async move {
            let (mut sock, _) = wrong_uid_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let _ = sock.read_to_end(&mut buf).await;
            buf.len()
        });
        let err = Servarr::connect("lidarr", "v1", &wrong_uid_meta, uid.wrapping_add(1))
            .await
            .err()
            .expect("wrong uid must fail closed");
        assert!(
            err.to_string()
                .contains("App socket owner could not be confirmed"),
            "unexpected error: {err}"
        );
        assert_eq!(
            received_bytes.await.unwrap(),
            0,
            "HTTP request and API key must never be sent to an unconfirmed peer"
        );

        // 3. Accepted wrong-UID socket must short-circuit promptly instead of waiting
        // out a multi-second poll budget.
        let accepted_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let accepted_port = accepted_listener.local_addr().unwrap().port();
        let accept_task = tokio::spawn(async move { accepted_listener.accept().await.unwrap().0 });
        let client = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, accepted_port))
            .await
            .unwrap();
        let server_conn = accept_task.await.unwrap();
        let client_port = client.local_addr().unwrap().port();
        let started = Instant::now();
        let wrong_uid_ok = tokio::task::spawn_blocking(move || {
            peer_is_app(
                accepted_port,
                client_port,
                uid.wrapping_add(1),
                Duration::from_secs(5),
            )
        })
        .await
        .unwrap();
        assert!(!wrong_uid_ok);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "accepted wrong-uid socket should reject promptly without exhausting budget (took {:?})",
            started.elapsed()
        );
        drop(server_conn);
        drop(client);

        // 4. Listener that never accepts: socket stays ESTABLISHED with uid=0, inode=0;
        // must fail closed for both non-root UID and UID 0.
        let unaccepted_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unaccepted_port = unaccepted_listener.local_addr().unwrap().port();
        let unaccepted_client =
            tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, unaccepted_port))
                .await
                .unwrap();
        let unaccepted_client_port = unaccepted_client.local_addr().unwrap().port();
        let (unaccepted_uid_ok, unaccepted_root_ok) = tokio::task::spawn_blocking(move || {
            (
                peer_is_app(
                    unaccepted_port,
                    unaccepted_client_port,
                    uid,
                    Duration::from_millis(30),
                ),
                peer_is_app(
                    unaccepted_port,
                    unaccepted_client_port,
                    0,
                    Duration::from_millis(30),
                ),
            )
        })
        .await
        .unwrap();
        assert!(
            !unaccepted_uid_ok,
            "unaccepted socket (inode=0) must never confirm uid"
        );
        assert!(
            !unaccepted_root_ok,
            "unaccepted socket (uid=0, inode=0) must never confirm root uid"
        );
        drop(unaccepted_client);
        drop(unaccepted_listener);
    }
}
