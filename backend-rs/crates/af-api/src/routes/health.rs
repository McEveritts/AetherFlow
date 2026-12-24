use super::{OPENAPI_YAML, START_TIME};
use crate::auth::api_error;
use crate::ws::{extract_client_ip, extract_client_ip_for_peer};
use af_models::api_session::{
    HealthReport, HealthState, LivenessReport, ReadinessReport, ServiceReadiness,
};
use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use std::env;

pub(super) async fn health_check() -> Json<HealthReport> {
    let check_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::task::spawn_blocking(af_db::db_health_check),
    )
    .await;
    let (status, database, db_latency_ms) = match check_res {
        Ok(Ok(Ok(val))) => (
            HealthState::Ok,
            HealthState::Ok,
            val.get("latency_ms").and_then(|v| v.as_i64()).unwrap_or(0),
        ),
        _ => (HealthState::Degraded, HealthState::Unreachable, 0),
    };
    // Keep host GPU/FFmpeg transcoding hardware details off unauthenticated public /health;
    // authenticated tunnel /health serves cached local transcode capabilities to paired peers.
    Json(HealthReport {
        status,
        uptime: uptime_text(),
        version: af_runner::af_release::runtime::runtime_identity()
            .version
            .clone(),
        database,
        db_latency_ms,
        peer_protocol: crate::peers::PEER_PROTOCOL_VERSION,
        capabilities: crate::peers::capabilities()
            .into_iter()
            .map(String::from)
            .collect(),
        transcode: None,
    })
}

fn uptime_text() -> String {
    format!("{:.1}s", START_TIME.elapsed().as_secs_f64())
}

pub(super) async fn health_live() -> Json<LivenessReport> {
    Json(LivenessReport {
        status: HealthState::Alive,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ReadinessStatus {
    http_status: StatusCode,
    status: HealthState,
    database: HealthState,
    runner: HealthState,
}

pub(super) fn privileged_runner_is_enabled() -> bool {
    env::var("PRIVILEGED_RUNNER_ENABLED").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        )
    })
}

pub(super) async fn evaluate_readiness() -> ReadinessStatus {
    let runner_enabled = privileged_runner_is_enabled();
    let (db_ready, runner_state) = if runner_enabled {
        let (db_ready, runner_ready) =
            tokio::join!(database_is_ready(), af_runner::runner_is_ready());
        (db_ready, HealthState::reachable(runner_ready))
    } else {
        (database_is_ready().await, HealthState::Disabled)
    };

    let ready = db_ready && (!runner_enabled || runner_state == HealthState::Ok);
    ReadinessStatus {
        http_status: if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        status: if ready {
            HealthState::Ready
        } else {
            HealthState::NotReady
        },
        database: HealthState::reachable(db_ready),
        runner: runner_state,
    }
}

pub(super) async fn health_ready() -> Response {
    let readiness = evaluate_readiness().await;
    (
        readiness.http_status,
        Json(ReadinessReport {
            status: readiness.status,
            database: readiness.database,
            runner: readiness.runner,
            redis: HealthState::Disabled,
            uptime: uptime_text(),
            version: af_runner::af_release::runtime::runtime_identity()
                .version
                .clone(),
        }),
    )
        .into_response()
}

pub(crate) async fn database_is_ready() -> bool {
    let ready = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::task::spawn_blocking(|| af_db::db_readiness_check().map(|_| ())),
    )
    .await;
    matches!(ready, Ok(Ok(Ok(()))))
}

pub(super) async fn authenticated_ready() -> Response {
    let readiness = evaluate_readiness().await;
    (
        readiness.http_status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(ServiceReadiness {
            service: "aetherflow-api".into(),
            status: readiness.status,
            database: readiness.database,
            runner: readiness.runner,
        }),
    )
        .into_response()
}

pub(super) async fn is_metrics_request_authorized(req: Request) -> bool {
    let (parts, _body) = req.into_parts();
    drop(_body);

    if env::var("METRICS_PUBLIC")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true"))
        .unwrap_or(false)
    {
        return true;
    }

    let peer_ip = parts
        .extensions
        .get::<axum::extract::connect_info::ConnectInfo<std::net::SocketAddr>>()
        .map(|axum::extract::connect_info::ConnectInfo(addr)| addr.ip().to_canonical());

    let bearer = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(presented) = bearer {
        if let Ok(expected) = env::var("METRICS_BEARER_TOKEN") {
            let expected = expected.trim();
            if !expected.is_empty()
                && af_models::constant_time_eq(presented.as_bytes(), expected.as_bytes())
            {
                return true;
            }
        }
    }

    let Some(raw_token) = crate::auth::resolve_raw_token(&parts.headers) else {
        return false;
    };
    let Ok(claims) = crate::auth::decode_session_claims(&raw_token, false) else {
        return false;
    };
    if !claims.plugin_id.trim().is_empty() || !claims.plugin_scopes.is_empty() {
        return false;
    }
    let ua = parts
        .headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let client_ip = extract_client_ip_for_peer(&parts.headers, peer_ip);
    let hdr_ip = extract_client_ip(&parts.headers);
    if !crate::auth::matches_client_fingerprint(&claims.cfp, &client_ip, &ua)
        && !crate::auth::matches_client_fingerprint(&claims.cfp, &hdr_ip, &ua)
    {
        return false;
    }
    let caller_strict_fp = crate::auth::legacy_client_fingerprint(&client_ip, &ua);
    crate::auth::blocking_auth_work(move || {
        let Ok(conn) = af_db::get_read_conn() else {
            return false;
        };
        let Ok(subj) = crate::auth::verify_active_session_on_conn(
            &conn,
            claims.user_id,
            &claims.jti,
            claims.ver,
            chrono::Utc::now().timestamp(),
            crate::auth::RotationGrace::StrictFingerprint(&caller_strict_fp),
        ) else {
            return false;
        };
        subj.role.eq_ignore_ascii_case("admin")
    })
    .await
    .unwrap_or(false)
}

pub(super) async fn prometheus_metrics(req: Request) -> Response {
    if !is_metrics_request_authorized(req).await {
        return api_error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized");
    }

    let Ok(Some(m)) = tokio::task::spawn_blocking(af_hardware::get_system_metrics_core).await
    else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to collect system metrics",
        );
    };
    let mem_total_gb = m.memory.get("total").copied().unwrap_or(0.0);
    let mem_used_gb = m.memory.get("used").copied().unwrap_or(0.0);
    let mem_pct = if mem_total_gb > 0.0 {
        (mem_used_gb / mem_total_gb) * 100.0
    } else {
        0.0
    };
    let disk_total_gb = m.disk_space.get("total").copied().unwrap_or(0.0);
    let disk_used_gb = m.disk_space.get("used").copied().unwrap_or(0.0);
    let disk_pct = if disk_total_gb > 0.0 {
        (disk_used_gb / disk_total_gb) * 100.0
    } else {
        0.0
    };

    let version = af_runner::af_release::runtime::runtime_identity()
        .version
        .clone();
    let body = format!(
        "# HELP aetherflow_process_uptime_seconds Process uptime in seconds\n\
         # TYPE aetherflow_process_uptime_seconds gauge\n\
         aetherflow_process_uptime_seconds {:.2}\n\
         # HELP aetherflow_system_cpu_percent Host CPU usage percentage\n\
         # TYPE aetherflow_system_cpu_percent gauge\n\
         aetherflow_system_cpu_percent {:.2}\n\
         # HELP aetherflow_system_memory_total_bytes Total physical memory in bytes\n\
         # TYPE aetherflow_system_memory_total_bytes gauge\n\
         aetherflow_system_memory_total_bytes {:.0}\n\
         # HELP aetherflow_system_memory_used_bytes Used physical memory in bytes\n\
         # TYPE aetherflow_system_memory_used_bytes gauge\n\
         aetherflow_system_memory_used_bytes {:.0}\n\
         # HELP aetherflow_system_memory_percent Memory usage percentage\n\
         # TYPE aetherflow_system_memory_percent gauge\n\
         aetherflow_system_memory_percent {:.2}\n\
         # HELP aetherflow_system_disk_percent Root disk usage percentage\n\
         # TYPE aetherflow_system_disk_percent gauge\n\
         aetherflow_system_disk_percent {:.2}\n\
         # HELP aetherflow_build_info Build metadata\n\
         # TYPE aetherflow_build_info gauge\n\
         aetherflow_build_info{{runtime=\"rust\",version=\"{}\",os=\"{}\",arch=\"{}\"}} 1\n",
        START_TIME.elapsed().as_secs_f64(),
        m.cpu_usage,
        mem_total_gb * 1073741824.0,
        mem_used_gb * 1073741824.0,
        mem_pct,
        disk_pct,
        version,
        env::consts::OS,
        env::consts::ARCH
    );

    let mut resp = body.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    resp
}

pub(super) async fn get_openapi_spec() -> Response {
    let mut resp = OPENAPI_YAML.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/yaml; charset=utf-8"),
    );
    resp
}

// ─────────────────────────────────────────────────────────────────────────────
// Hardware, Metrics, Services & Marketplace
// ─────────────────────────────────────────────────────────────────────────────

pub(super) async fn get_system_metrics() -> Response {
    match tokio::task::spawn_blocking(af_hardware::get_system_metrics_core).await {
        Ok(Some(metrics)) => Json(metrics).into_response(),
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Failed to collect system metrics",
        ),
    }
}

pub(super) async fn get_hardware_info() -> Json<af_models::HardwareReport> {
    Json(af_hardware::get_detailed_hardware())
}
