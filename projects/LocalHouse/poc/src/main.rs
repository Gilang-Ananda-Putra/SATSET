use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use serde_json::{Value, json};
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

use localhouse_rust_poc::supervisor::{ProcessSupervisor, SubmitError};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    recover_owner_crash_state();

    let supervisor = ProcessSupervisor::new(worker_path(), 2, 8, Duration::from_secs(30));
    let shutdown_supervisor = supervisor.clone();
    let mut app = Router::new()
        .route(
            "/health",
            get(|| async { Json(json!({"status": "ok", "service": "localhouse-poc"})) }),
        )
        .route("/jobs/demo", axum::routing::post(submit_demo))
        .route("/jobs/{id}", get(get_job).delete(cancel_job));

    // Test-only process-tree probe route. It is not mounted in normal runs.
    if std::env::var("LOCALHOUSE_ENABLE_TEST_ENDPOINTS").as_deref() == Ok("1") {
        app = app.route("/jobs/test-tree", axum::routing::post(submit_test_tree));
    }
    let app = app.with_state(supervisor);

    // This POC has no authentication or HTTPS. Keep it on loopback only.
    let default_address = SocketAddr::from(([127, 0, 0, 1], 8787));
    let address = match std::env::var("LOCALHOUSE_BIND_ADDR") {
        Ok(value) => {
            let parsed = value
                .parse::<SocketAddr>()
                .expect("valid LOCALHOUSE_BIND_ADDR");
            assert!(
                parsed.ip().is_loopback(),
                "LocalHouse POC must bind to loopback"
            );
            parsed
        }
        Err(_) => default_address,
    };
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("bind loopback server");
    let address = listener.local_addr().expect("read bound server address");
    tracing::info!(%address, "LocalHouse POC server started");

    let server = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal());
    if let Err(error) = server.await {
        tracing::error!(%error, "server stopped with error");
    }

    if let Err(error) = shutdown_supervisor.shutdown(Duration::from_secs(15)).await {
        tracing::error!(%error, "supervisor did not drain within shutdown deadline");
        std::process::exit(1);
    }
    tracing::info!("all LocalHouse jobs drained; shutdown complete");
}

#[cfg(target_os = "linux")]
fn recover_owner_crash_state() {
    if let Err(error) = child_tree::linux::enable_subreaper() {
        tracing::warn!(%error, "could not enable Linux child subreaper");
    }
    match child_tree::linux::sweep_stale_cgroups() {
        Ok(count) => tracing::info!(
            stale_cgroups_recovered = count,
            "Linux stale cgroup sweep completed"
        ),
        Err(error) => tracing::warn!(%error, "Linux stale cgroup sweep failed"),
    }
}

#[cfg(not(target_os = "linux"))]
fn recover_owner_crash_state() {}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    tokio::select! {
        result = tokio::signal::ctrl_c() => {
            if let Err(error) = result {
                tracing::warn!(%error, "failed to listen for Ctrl+C");
            }
        }
        _ = terminate.recv() => {
            tracing::info!("SIGTERM received");
        }
    }
}

#[cfg(windows)]
async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::warn!(%error, "failed to listen for Ctrl+C");
    }
}

async fn submit_test_tree(
    State(supervisor): State<ProcessSupervisor>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let marker_path = input
        .get("marker_path")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "marker_path is required"})),
            )
        })?;
    let parent_duration_ms = input
        .get("parent_duration_ms")
        .and_then(Value::as_u64)
        .unwrap_or(8_000)
        .clamp(100, 30_000);
    let grandchild_delay_ms = input
        .get("grandchild_delay_ms")
        .and_then(Value::as_u64)
        .unwrap_or(2_000)
        .clamp(100, 20_000);

    match supervisor
        .submit_tree_probe(marker_path, parent_duration_ms, grandchild_delay_ms)
        .await
    {
        Ok(job) => Ok(Json(json!({
            "id": job.id,
            "status": job.status,
            "containment": job.containment
        }))),
        Err(error) => Err(map_error(error)),
    }
}

async fn submit_demo(
    State(supervisor): State<ProcessSupervisor>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let duration_ms = input
        .get("duration_ms")
        .and_then(Value::as_u64)
        .unwrap_or(1_000);
    let steps = input
        .get("steps")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .min(u8::MAX as u64) as u8;

    match supervisor.submit_demo(duration_ms, steps).await {
        Ok(job) => Ok(Json(json!({
            "id": job.id,
            "status": job.status,
            "progress_percent": job.progress_percent,
            "containment": job.containment
        }))),
        Err(error) => Err(map_error(error)),
    }
}

async fn get_job(
    State(supervisor): State<ProcessSupervisor>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let id = Uuid::parse_str(&id).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid job id"})),
        )
    })?;

    supervisor
        .get(id)
        .await
        .map(|job| Json(json!(job)))
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "job not found"})),
            )
        })
}

async fn cancel_job(
    State(supervisor): State<ProcessSupervisor>,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    let id = Uuid::parse_str(&id).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid job id"})),
        )
    })?;

    supervisor
        .cancel(id)
        .await
        .map(|_| StatusCode::ACCEPTED)
        .map_err(map_error)
}

fn map_error(error: SubmitError) -> (StatusCode, Json<Value>) {
    let status = match error {
        SubmitError::NotFound => StatusCode::NOT_FOUND,
        SubmitError::QueueFull => StatusCode::TOO_MANY_REQUESTS,
        SubmitError::AlreadyFinished => StatusCode::CONFLICT,
        SubmitError::ShuttingDown => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, Json(json!({"error": error.to_string()})))
}

fn worker_path() -> PathBuf {
    let executable = std::env::current_exe().expect("current executable path");
    let name = if cfg!(windows) {
        "localhouse-worker-fixture.exe"
    } else {
        "localhouse-worker-fixture"
    };
    executable.parent().expect("binary directory").join(name)
}
