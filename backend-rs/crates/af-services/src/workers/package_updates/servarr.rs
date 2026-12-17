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

// A stopped service's unprivileged port can be reused. Check the *connected*
// server socket (including IPv4-mapped IPv6) before giving it the app's key.
fn peer_is_app(server: u16, client: u16, uid: u32) -> bool {
    let loopback = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
    let mapped = u32::from_ne_bytes([0, 0, 255, 255]);
    [
        ("/proc/net/tcp", format!("{loopback:08X}")),
        (
            "/proc/net/tcp6",
            format!("0000000000000000{mapped:08X}{loopback:08X}"),
        ),
    ]
    .into_iter()
    .any(|(path, addr)| {
        let Ok(file) = fs::File::open(path) else {
            return false;
        };
        let local = format!("{addr}:{server:04X}");
        let remote = format!("{addr}:{client:04X}");
        BufReader::new(file.take(16 * 1024 * 1024))
            .lines()
            .map_while(Result::ok)
            .any(|line| {
                let mut fields = line.split_ascii_whitespace().skip(1);
                fields.next() == Some(&local)
                    && fields.next() == Some(&remote)
                    && fields.next() == Some("01")
                    && fields.nth(3).and_then(|s| s.parse::<u32>().ok()) == Some(uid)
            })
    })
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
        tokio::time::timeout(timeout, async {
            let stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?;
            let client_port = stream.local_addr()?.port();
            let (server, uid) = (self.port, self.uid);
            anyhow::ensure!(
                tokio::task::spawn_blocking(move || peer_is_app(server, client_port, uid)).await?,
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
}
