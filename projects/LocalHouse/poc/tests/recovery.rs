use std::{net::SocketAddr, path::{Path, PathBuf}, process::Stdio, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{sleep, timeout},
};
use uuid::Uuid;

fn marker_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("localhouse-p3-5-{label}-{}.marker", Uuid::new_v4()))
}

async fn http_json(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> std::io::Result<(u16, serde_json::Value)> {
    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;

    let response = String::from_utf8_lossy(&response);
    let (headers, response_body) = response.split_once("\r\n\r\n").ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid HTTP response")
    })?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "missing HTTP status")
        })?;
    let value = serde_json::from_str(response_body).unwrap_or(serde_json::Value::Null);
    Ok((status, value))
}

async fn start_test_server() -> (Child, SocketAddr) {
    let reservation = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve loopback port");
    let address = reservation.local_addr().expect("read reserved port");
    drop(reservation);

    let mut command = Command::new(env!("CARGO_BIN_EXE_localhouse-server"));
    command
        .env("LOCALHOUSE_BIND_ADDR", address.to_string())
        .env("LOCALHOUSE_ENABLE_TEST_ENDPOINTS", "1")
        .env("RUST_LOG", "error")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut server = command.spawn().expect("spawn LocalHouse Axum server");

    timeout(Duration::from_secs(8), async {
        loop {
            if let Ok((200, _)) = http_json(address, "GET", "/health", None).await {
                break;
            }
            if let Some(status) = server.try_wait().expect("poll server process") {
                panic!("LocalHouse server exited before becoming ready: {status}");
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("LocalHouse server should answer health checks");

    (server, address)
}

async fn wait_for_spawned(address: SocketAddr, job_id: &str) -> serde_json::Value {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Ok((200, job)) =
                http_json(address, "GET", &format!("/jobs/{job_id}"), None).await
            {
                if job["message"] == "Grandchild spawned" {
                    break job;
                }
                if job["status"] == "failed" {
                    panic!("job failed before descendant startup: {job}");
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("HTTP-submitted worker should confirm that its grandchild is active")
}

async fn submit_tree(
    address: SocketAddr,
    marker: &Path,
    parent_duration_ms: u64,
    grandchild_delay_ms: u64,
) -> (String, serde_json::Value) {
    let payload = serde_json::json!({
        "marker_path": marker.to_string_lossy(),
        "parent_duration_ms": parent_duration_ms,
        "grandchild_delay_ms": grandchild_delay_ms
    })
    .to_string();
    let (status, submitted) = http_json(
        address,
        "POST",
        "/jobs/test-tree",
        Some(&payload),
    )
    .await
    .expect("submit process-tree job through HTTP");
    assert_eq!(status, 200, "HTTP submit response: {submitted}");
    let job_id = submitted["id"]
        .as_str()
        .expect("submitted job should have an ID")
        .to_owned();
    let record = wait_for_spawned(address, &job_id).await;
    (job_id, record)
}

async fn cancel_http_job(address: SocketAddr, job_id: &str) {
    let (status, body) = http_json(
        address,
        "DELETE",
        &format!("/jobs/{job_id}"),
        None,
    )
    .await
    .expect("cancel HTTP-submitted job");
    assert_eq!(status, 202, "HTTP cancellation response: {body}");

    timeout(Duration::from_secs(6), async {
        loop {
            if let Ok((200, job)) =
                http_json(address, "GET", &format!("/jobs/{job_id}"), None).await
                && matches!(
                    job["status"].as_str(),
                    Some("cancelled" | "completed" | "failed" | "timed_out")
                )
            {
                break job;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cancelled job should reach a terminal state");
}

async fn stop_server_abruptly(server: &mut Child) {
    server
        .kill()
        .await
        .expect("forcibly terminate LocalHouse server");
    let status = timeout(Duration::from_secs(5), server.wait())
        .await
        .expect("server process should terminate")
        .expect("wait for terminated server");
    assert!(
        !status.success(),
        "server should not finish gracefully after forced termination: {status}"
    );
}

async fn wait_for_marker(marker: &Path, wait: Duration) {
    timeout(wait, async {
        while !marker.exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("expected grandchild marker was not written");
}

#[tokio::test]
async fn concurrent_job_cancellation_does_not_close_another_jobs_tree() {
    let (mut server, address) = start_test_server().await;
    let cancelled_marker = marker_path("concurrent-cancelled");
    let surviving_marker = marker_path("concurrent-survivor");

    let (cancelled_job, cancelled_record) =
        submit_tree(address, &cancelled_marker, 8_000, 5_000).await;
    let (surviving_job, surviving_record) =
        submit_tree(address, &surviving_marker, 8_000, 3_000).await;

    let cancelled_backend = cancelled_record["containment"]["backend"]
        .as_str()
        .unwrap_or("unknown");
    let surviving_backend = surviving_record["containment"]["backend"]
        .as_str()
        .unwrap_or("unknown");
    assert_eq!(
        cancelled_backend, surviving_backend,
        "concurrent jobs should use the same configured containment backend"
    );

    cancel_http_job(address, &cancelled_job).await;

    sleep(Duration::from_millis(5_200)).await;
    assert!(
        !cancelled_marker.exists(),
        "cancelled job's grandchild wrote its marker after its own tree was closed"
    );

    wait_for_marker(&surviving_marker, Duration::from_secs(3)).await;
    assert!(
        surviving_marker.exists(),
        "closing one job's guardian/tree must not stop the concurrent sibling job"
    );

    cancel_http_job(address, &surviving_job).await;
    stop_server_abruptly(&mut server).await;

    let _ = std::fs::remove_file(cancelled_marker);
    let _ = std::fs::remove_file(surviving_marker);
}

#[tokio::test]
async fn repeated_abrupt_server_exits_clean_concurrent_jobs() {
    for round in 0..2 {
        let (mut server, address) = start_test_server().await;
        let job_count = if round == 0 { 2 } else { 1 };
        let mut jobs = Vec::with_capacity(job_count);

        for index in 0..job_count {
            let marker = marker_path(&format!("crash-round-{round}-job-{index}"));
            let (job_id, record) = submit_tree(address, &marker, 8_000, 3_500).await;
            jobs.push((job_id, marker, record));
        }

        let backend = jobs[0].2["containment"]["backend"]
            .as_str()
            .unwrap_or("unknown");

        #[cfg(target_os = "linux")]
        if backend == "linux_cgroup_v2" {
            for (job_id, _, _) in &jobs {
                cancel_http_job(address, job_id).await;
            }
            stop_server_abruptly(&mut server).await;
            println!(
                "SKIP: forced owner-crash verification on delegated cgroup v2 requires the opt-in stale-recovery test"
            );
            return;
        }

        #[cfg(target_os = "linux")]
        assert_eq!(backend, "unix_process_group");
        #[cfg(target_os = "macos")]
        assert_eq!(backend, "unix_process_group");
        #[cfg(windows)]
        assert_eq!(backend, "windows_job_object");

        stop_server_abruptly(&mut server).await;
        sleep(Duration::from_millis(4_000)).await;

        for (_, marker, _) in &jobs {
            assert!(
                !marker.exists(),
                "grandchild survived abrupt server exit in crash round {round}: {}",
                marker.display()
            );
            let _ = std::fs::remove_file(marker);
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn opt_in_linux_cgroup_owner_crash_recovery_is_swept_on_startup() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    if std::env::var("LOCALHOUSE_RUN_CGROUP_RECOVERY").as_deref() != Ok("1") {
        println!(
            "SKIP: set LOCALHOUSE_RUN_CGROUP_RECOVERY=1 inside a delegated cgroup v2 scope to run this host-specific test"
        );
        return;
    }

    let marker = marker_path("delegated-cgroup-owner-crash");
    let mut owner_command =
        Command::new(env!("CARGO_BIN_EXE_localhouse-owner-crash-fixture"));
    owner_command
        .arg(&marker)
        .arg("--force-cgroup-owner-crash")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut owner = owner_command
        .spawn()
        .expect("spawn disposable supervisor owner");

    let stdout = owner.stdout.take().expect("owner readiness stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let readiness = timeout(Duration::from_secs(12), reader.read_line(&mut line))
        .await
        .expect("owner should report an active worker and grandchild");
    assert!(
        readiness.expect("read owner readiness") > 0,
        "owner exited before readiness"
    );

    let fields: Vec<&str> = line.split_whitespace().collect();
    assert!(
        fields.len() == 4
            && fields[0] == "LOCALHOUSE-OWNER-CRASH/1"
            && fields[1] == "READY",
        "invalid owner readiness response: {line:?}"
    );
    let backend = fields[2];
    let current_cgroup = std::fs::read_to_string("/proc/self/cgroup")
        .expect("read current test process cgroup membership");
    let unified_path = current_cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .expect("process must belong to a unified cgroup v2 hierarchy");
    let scope_path = std::path::Path::new("/sys/fs/cgroup")
        .join(unified_path.trim_start_matches('/'));
    let controllers = std::fs::read_to_string(scope_path.join("cgroup.controllers"))
        .expect("read delegated scope controllers");
    println!(
        "LOCALHOUSE-CGROUP-RECOVERY/1 backend={backend} scope={} controllers={}",
        scope_path.display(),
        controllers.trim()
    );

    owner
        .kill()
        .await
        .expect("forcibly terminate disposable supervisor owner");
    let owner_status = timeout(Duration::from_secs(5), owner.wait())
        .await
        .expect("owner process should terminate")
        .expect("wait for terminated owner");
    assert!(
        !owner_status.success(),
        "owner should not finish gracefully: {owner_status}"
    );

    assert_eq!(
        backend, "linux_cgroup_v2",
        "delegated-cgroup recovery was explicitly requested, but the owner selected {backend}; \
         the test must not pass on process-group fallback"
    );

    let selected = child_tree::linux::sweep_stale_cgroups()
        .expect("sweep stale delegated cgroups after owner crash");
    assert!(
        selected > 0,
        "startup sweep should select the stale cgroup left by the terminated owner"
    );

    sleep(Duration::from_millis(2_500)).await;
    assert!(
        !marker.exists(),
        "grandchild survived after stale delegated cgroup recovery"
    );
    println!(
        "PASS: stale cgroup recovery selected {selected} stale group(s) and prevented the grandchild marker"
    );
    let _ = std::fs::remove_file(marker);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn opt_in_linux_cgroup_concurrent_repeated_owner_crashes_are_swept() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    const OWNERS_PER_ROUND: usize = 2;
    const CRASH_ROUNDS: usize = 2;

    if std::env::var("LOCALHOUSE_RUN_CGROUP_RECOVERY").as_deref() != Ok("1") {
        println!(
            "SKIP: set LOCALHOUSE_RUN_CGROUP_RECOVERY=1 inside a delegated cgroup v2 scope to run this host-specific test"
        );
        return;
    }

    for round in 0..CRASH_ROUNDS {
        let mut owners: Vec<(Child, PathBuf)> = Vec::with_capacity(OWNERS_PER_ROUND);

        for owner_index in 0..OWNERS_PER_ROUND {
            let marker = marker_path(&format!(
                "delegated-cgroup-round-{round}-owner-{owner_index}"
            ));
            let mut command =
                Command::new(env!("CARGO_BIN_EXE_localhouse-owner-crash-fixture"));
            command
                .arg(&marker)
                .arg("--force-cgroup-owner-crash")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut owner = command
                .spawn()
                .expect("spawn concurrent delegated-cgroup supervisor owner");

            let stdout = owner.stdout.take().expect("owner readiness stdout");
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let readiness = timeout(Duration::from_secs(12), reader.read_line(&mut line))
                .await
                .expect("owner should report an active cgroup-backed worker and grandchild");
            assert!(
                readiness.expect("read owner readiness") > 0,
                "owner exited before readiness in round {round}, owner {owner_index}"
            );

            let fields: Vec<&str> = line.split_whitespace().collect();
            assert!(
                fields.len() == 4
                    && fields[0] == "LOCALHOUSE-OWNER-CRASH/1"
                    && fields[1] == "READY",
                "invalid owner readiness response in round {round}, owner {owner_index}: {line:?}"
            );
            assert_eq!(
                fields[2], "linux_cgroup_v2",
                "delegated-cgroup crash test must not pass on process-group fallback"
            );

            let current_cgroup = std::fs::read_to_string("/proc/self/cgroup")
                .expect("read current test process cgroup membership");
            let unified_path = current_cgroup
                .lines()
                .find_map(|entry| entry.strip_prefix("0::"))
                .expect("process must belong to a unified cgroup v2 hierarchy");
            let scope_path = Path::new("/sys/fs/cgroup")
                .join(unified_path.trim_start_matches('/'));
            let controllers = std::fs::read_to_string(scope_path.join("cgroup.controllers"))
                .expect("read delegated scope controllers");
            println!(
                "LOCALHOUSE-CGROUP-RECOVERY/2 round={round} owner={owner_index} backend={} scope={} controllers={}",
                fields[2],
                scope_path.display(),
                controllers.trim()
            );

            owners.push((owner, marker));
        }

        // All owners are ready before any is terminated, so every crash round
        // exercises concurrent cgroup-backed worker trees.
        for (owner, _) in &mut owners {
            owner
                .kill()
                .await
                .expect("forcibly terminate concurrent supervisor owner");
        }
        for (owner, _) in &mut owners {
            let status = timeout(Duration::from_secs(5), owner.wait())
                .await
                .expect("owner process should terminate")
                .expect("wait for terminated owner");
            assert!(
                !status.success(),
                "owner should not finish gracefully after forced termination: {status}"
            );
        }

        let selected = child_tree::linux::sweep_stale_cgroups()
            .expect("sweep stale delegated cgroups after concurrent owner crashes");
        assert!(
            selected >= OWNERS_PER_ROUND,
            "expected at least {OWNERS_PER_ROUND} stale cgroups after concurrent owner crashes, selected {selected}"
        );

        sleep(Duration::from_millis(2_500)).await;
        for (_, marker) in &owners {
            assert!(
                !marker.exists(),
                "grandchild survived delegated-cgroup recovery in round {round}: {}",
                marker.display()
            );
            let _ = std::fs::remove_file(marker);
        }

        println!(
            "PASS: delegated-cgroup crash round {round} recovered {selected} stale group(s) from {OWNERS_PER_ROUND} concurrent owner crashes"
        );
    }

    println!(
        "PASS: concurrent/repeated delegated-cgroup recovery completed across {CRASH_ROUNDS} rounds and {} forced owner crashes",
        OWNERS_PER_ROUND * CRASH_ROUNDS
    );
}

