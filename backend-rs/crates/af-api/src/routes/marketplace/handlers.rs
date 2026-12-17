use super::dispatch::dispatch_package_lifecycle_with_target;
use crate::auth::{api_error, AuthUser, PeerPrincipal};
use crate::peers::errors::PeerError;
use crate::peers::scopes::is_jellyfin_update_package_id;
use axum::extract::{Extension, Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
pub(crate) struct PackageActionQuery {
    #[serde(default)]
    expected_target_version: Option<String>,
    #[serde(default)]
    target_version: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(in crate::routes) struct PackageTargetPayload {
    #[serde(default)]
    expected_target_version: Option<String>,
    #[serde(default)]
    target_version: Option<String>,
}

pub(in crate::routes) fn extract_expected_target_version(
    bytes: &[u8],
) -> Result<Option<String>, StatusCode> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let val: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    let obj = val.as_object().ok_or(StatusCode::BAD_REQUEST)?;

    if let Some(target_val) = obj.get("expected_target_version") {
        if !target_val.is_null() && !target_val.is_string() {
            return Err(StatusCode::BAD_REQUEST);
        }
    }
    if let Some(target_val) = obj.get("target_version") {
        if !target_val.is_null() && !target_val.is_string() {
            return Err(StatusCode::BAD_REQUEST);
        }
    }

    let parsed: PackageTargetPayload =
        serde_json::from_value(serde_json::Value::Object(obj.clone()))
            .map_err(|_| StatusCode::BAD_REQUEST)?;
    let res = parsed
        .expected_target_version
        .or(parsed.target_version)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(res)
}

pub(in crate::routes) async fn install_package(
    Path(id): Path<String>,
    Query(query): Query<PackageActionQuery>,
    Extension(auth_user): Extension<AuthUser>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let target = match extract_expected_target_version(&body) {
        Ok(t) => t
            .or_else(|| query.expected_target_version.or(query.target_version))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Err(code) => {
            return api_error(
                code,
                "BAD_REQUEST",
                "Malformed JSON or invalid expected_target_version",
            )
        }
    };
    let clean_id = id.trim_start_matches("package-");
    let has_legacy_upgrade = match af_services::package_has_legacy_upgrade_receipt(clean_id) {
        Ok(present) => present,
        Err(err) => {
            return api_error(
                StatusCode::CONFLICT,
                "UNSAFE_INSTALLATION_LOCK",
                format!("Unsafe installation lock detected: {err}"),
            );
        }
    };
    let action = if af_services::is_package_installed(clean_id) || has_legacy_upgrade {
        "reinstall"
    } else {
        "install"
    };
    dispatch_package_lifecycle_with_target(
        id,
        action,
        "installing",
        false,
        target,
        auth_user,
        headers,
    )
    .await
}

pub(crate) async fn reinstall_package(
    Path(id): Path<String>,
    Query(query): Query<PackageActionQuery>,
    Extension(auth_user): Extension<AuthUser>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let target = match extract_expected_target_version(&body) {
        Ok(t) => t
            .or_else(|| query.expected_target_version.or(query.target_version))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Err(code) => {
            return api_error(
                code,
                "BAD_REQUEST",
                "Malformed JSON or invalid expected_target_version",
            )
        }
    };
    dispatch_package_lifecycle_with_target(
        id,
        "reinstall",
        "installing",
        false,
        target,
        auth_user,
        headers,
    )
    .await
}

#[derive(Debug, Default, Deserialize)]
pub(in crate::routes) struct UninstallQuery {
    #[serde(default)]
    pub(in crate::routes) purge: Option<String>,
}

/// Removal is data-preserving unless the caller explicitly asks for a purge
/// with `?purge=true`. Any other value is rejected rather than guessed.
pub(in crate::routes) fn parse_uninstall_purge(query: &UninstallQuery) -> Result<bool, String> {
    match query.purge.as_deref().map(str::trim) {
        None | Some("") | Some("false") | Some("0") => Ok(false),
        Some("true") | Some("1") => Ok(true),
        Some(other) => Err(format!(
            "Invalid purge value {:?}; use purge=true for an explicit data purge",
            other
        )),
    }
}

pub(in crate::routes) async fn uninstall_package(
    Path(id): Path<String>,
    Query(query): Query<UninstallQuery>,
    Extension(auth_user): Extension<AuthUser>,
    headers: HeaderMap,
) -> Response {
    let purge = match parse_uninstall_purge(&query) {
        Ok(purge) => purge,
        Err(message) => return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
    };
    dispatch_package_lifecycle_with_target(
        id,
        "remove",
        "uninstalling",
        purge,
        None,
        auth_user,
        headers,
    )
    .await
}

pub(in crate::routes) async fn update_package(
    Path(id): Path<String>,
    Query(query): Query<PackageActionQuery>,
    Extension(auth_user): Extension<AuthUser>,
    peer_principal: Option<Extension<PeerPrincipal>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Some(Extension(peer)) = peer_principal {
        if !peer.access.marketplace.allows_write() && !is_jellyfin_update_package_id(&id) {
            let err = PeerError::peer_scope_denied(
                &peer.local_server,
                "package_update",
                "Grant scope updates:write authorizes Jellyfin updates only; marketplace:write is required for other packages",
            );
            let mut resp = err.clone().into_response();
            resp.extensions_mut().insert(err);
            return resp;
        }
    }
    let target = match extract_expected_target_version(&body) {
        Ok(t) => t
            .or_else(|| query.expected_target_version.or(query.target_version))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Err(code) => {
            return api_error(
                code,
                "BAD_REQUEST",
                "Malformed JSON or invalid expected_target_version",
            )
        }
    };
    dispatch_package_lifecycle_with_target(
        id, "update", "updating", false, target, auth_user, headers,
    )
    .await
}

#[derive(Debug, Deserialize)]
pub(in crate::routes) struct PackageChannelPayload {
    channel: String,
}

pub(in crate::routes) async fn set_package_channel(
    Path(id): Path<String>,
    Extension(auth_user): Extension<AuthUser>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(response) = crate::auth::require_admin(&auth_user) {
        return *response;
    }

    let parsed: PackageChannelPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                "Malformed JSON or missing 'channel' field",
            );
        }
    };

    let raw_channel = parsed.channel.trim();
    if raw_channel != af_models::UPDATE_CHANNEL_STABLE
        && raw_channel != af_models::UPDATE_CHANNEL_NIGHTLY
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            format!(
                "Unknown update channel '{}'; expected 'stable' or 'nightly'",
                raw_channel
            ),
        );
    }
    let requested_channel = raw_channel.to_string();

    let pkg_id_lookup = id.clone();
    let actor = auth_user.username.clone();
    let requested_for_db = requested_channel.clone();
    #[allow(clippy::result_large_err)]
    let (pkg_name, pkg_label, update_channels, selected_channel, installed_channel) =
        match tokio::task::spawn_blocking(move || {
            let _admission_guard = af_runner::acquire_lifecycle_admission_lock_with_timeout(
                None,
                std::time::Duration::from_secs(3),
            )
            .map_err(|error| {
                if matches!(
                    error.downcast_ref::<af_runner::af_release::ReleaseError>(),
                    Some(af_runner::af_release::ReleaseError::LockBusy { .. })
                ) {
                    api_error(
                        StatusCode::CONFLICT,
                        "LIFECYCLE_ADMISSION_UNAVAILABLE",
                        "Another host operation is in progress. Retry after it finishes.",
                    )
                } else {
                    tracing::error!(%error, "Cannot acquire admission lock for channel change");
                    api_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "STATUS_UNAVAILABLE",
                        "Cannot update package channel right now; retry shortly",
                    )
                }
            })?;

            af_services::package_job_snapshot()
                .and_then(|_| af_services::reconcile_package_jobs_under_admission())
                .map_err(|_| {
                    api_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "STATUS_UNAVAILABLE",
                        "Lifecycle status could not be reconciled; retry shortly",
                    )
                })?;

            let pkgs = af_services::get_packages().map_err(|_| {
                api_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "STATUS_UNAVAILABLE",
                    "Package catalog and lifecycle status could not be confirmed; retry shortly",
                )
            })?;
            let Some(pkg) = pkgs.into_iter().find(|p| p.name == pkg_id_lookup) else {
                return Err(api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Package not found",
                ));
            };

            if requested_for_db == af_models::UPDATE_CHANNEL_NIGHTLY
                && !pkg
                    .update_channels
                    .contains_key(af_models::UPDATE_CHANNEL_NIGHTLY)
            {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "CHANNEL_UNSUPPORTED",
                    format!(
                        "Package '{}' does not declare a 'nightly' update channel",
                        pkg.name
                    ),
                ));
            }

            if matches!(
                pkg.status.as_str(),
                "installing" | "uninstalling" | "updating"
            ) {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Cannot change update channel while a lifecycle job is active for this package",
                ));
            }

            let row = af_db::set_selected_package_channel(&pkg.name, &requested_for_db, &actor)
                .map_err(|err| {
                    tracing::error!(
                        package = %pkg.name,
                        error = %err,
                        "Failed to persist package update channel"
                    );
                    api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "DATABASE_ERROR",
                        "Failed to update package channel",
                    )
                })?;
            af_services::workers::invalidate_package_update_for_channel_change(&pkg.name);

            let installed_channel = if pkg.status == "installed" {
                row.installed_channel
                    .filter(|ch| {
                        ch == af_models::UPDATE_CHANNEL_STABLE
                            || (ch == af_models::UPDATE_CHANNEL_NIGHTLY
                                && pkg
                                    .update_channels
                                    .contains_key(af_models::UPDATE_CHANNEL_NIGHTLY))
                    })
                    .unwrap_or_else(|| af_models::UPDATE_CHANNEL_STABLE.to_string())
            } else {
                String::new()
            };
            let update_channels = af_models::package_channel_options(&pkg.update_channels);
            Ok((
                pkg.name,
                pkg.label,
                update_channels,
                row.selected_channel,
                installed_channel,
            ))
        })
        .await
        {
            Ok(Ok(result)) => result,
            Ok(Err(response)) => return response,
            Err(_) => {
                return api_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "STATUS_UNAVAILABLE",
                    "Package channel update task failed",
                );
            }
        };

    let ip = crate::ws::extract_client_ip(&headers);
    let ua = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let details = format!("{pkg_label} ({selected_channel})");
    af_db::record_audit(
        auth_user.user_id,
        &auth_user.username,
        "package_channel_update",
        "package",
        &pkg_name,
        &details,
        &ip,
        ua,
    );

    let _ = af_services::workers::refresh_package_update_by_id_for_admin(&pkg_name).await;

    axum::response::Json(serde_json::json!({
        "package": pkg_name,
        "selected_channel": selected_channel,
        "installed_channel": installed_channel,
        "update_channels": update_channels,
    }))
    .into_response()
}

#[cfg(test)]
mod peer_update_scope_tests {
    use super::*;
    use af_db::peers::{AccessLevel, AccessMap};
    use axum::body::to_bytes;

    fn test_admin() -> AuthUser {
        AuthUser {
            user_id: 7,
            username: "peer-manager".to_string(),
            role: "admin".to_string(),
            jti: "peer-grant:test".to_string(),
            plugin_id: None,
            plugin_scopes: Vec::new(),
        }
    }

    fn test_peer(access: AccessMap) -> PeerPrincipal {
        PeerPrincipal {
            link_id: "link-1".to_string(),
            link_name: "manager-a".to_string(),
            local_server: "managed-b".to_string(),
            grant_id: "grant-1".to_string(),
            run_as_user_id: 7,
            run_as_username: "peer-manager".to_string(),
            access,
            origin_operator: Some("alice".to_string()),
            request_id: "req-pkg-scope-1".to_string(),
        }
    }

    #[tokio::test]
    async fn updates_write_only_allows_jellyfin_and_ffmpeg_and_rejects_other_packages() {
        let mut updates_only = AccessMap::none();
        updates_only.updates = AccessLevel::Write;

        // Non-Jellyfin packages must be rejected with 403 PEER_SCOPE_DENIED and attached PeerError.
        for pkg in ["sonarr", "plex", "radarr", "jellyfin-plugin"] {
            let resp = update_package(
                Path(pkg.to_string()),
                Query(PackageActionQuery::default()),
                Extension(test_admin()),
                Some(Extension(test_peer(updates_only.clone()))),
                HeaderMap::new(),
                axum::body::Bytes::from_static(b"not-json"),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "pkg={pkg}");
            assert!(
                matches!(
                    resp.extensions().get::<PeerError>(),
                    Some(PeerError::PeerScopeDenied(_))
                ),
                "response must attach PeerError::PeerScopeDenied for audit attribution: pkg={pkg}"
            );
            let body: serde_json::Value =
                serde_json::from_slice(&to_bytes(resp.into_body(), 8192).await.unwrap()).unwrap();
            assert_eq!(body["code"], "PEER_SCOPE_DENIED", "pkg={pkg}: {body}");
            assert_eq!(body["step"], "package_update", "pkg={pkg}: {body}");
        }

        // Jellyfin & jellyfin-ffmpeg* pass the PeerPrincipal scope check (reaching JSON validation -> 400).
        for pkg in [
            "jellyfin",
            "Jellyfin",
            "jellyfin-ffmpeg",
            "jellyfin-ffmpeg8",
        ] {
            let resp = update_package(
                Path(pkg.to_string()),
                Query(PackageActionQuery::default()),
                Extension(test_admin()),
                Some(Extension(test_peer(updates_only.clone()))),
                HeaderMap::new(),
                axum::body::Bytes::from_static(b"not-json"),
            )
            .await;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "updates:write must allow {pkg} past peer scope guard"
            );
        }

        // marketplace:write allows non-Jellyfin packages past the PeerPrincipal scope guard.
        let mut marketplace_write = AccessMap::none();
        marketplace_write.marketplace = AccessLevel::Write;
        let mp_resp = update_package(
            Path("sonarr".to_string()),
            Query(PackageActionQuery::default()),
            Extension(test_admin()),
            Some(Extension(test_peer(marketplace_write))),
            HeaderMap::new(),
            axum::body::Bytes::from_static(b"not-json"),
        )
        .await;
        assert_eq!(
            mp_resp.status(),
            StatusCode::BAD_REQUEST,
            "marketplace:write must allow non-Jellyfin packages past peer scope guard"
        );

        // Local human admin (no PeerPrincipal) is unaffected for any package.
        let local_resp = update_package(
            Path("sonarr".to_string()),
            Query(PackageActionQuery::default()),
            Extension(test_admin()),
            None,
            HeaderMap::new(),
            axum::body::Bytes::from_static(b"not-json"),
        )
        .await;
        assert_eq!(local_resp.status(), StatusCode::BAD_REQUEST);
    }
}
