use std::{path::PathBuf, time::Duration};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use localhouse_rust_poc::supervisor::ResourceLimitStatus;
use localhouse_rust_poc::supervisor::{JobStatus, ProcessSupervisor, SubmitError};
use localhouse_rust_poc::supervisor::{ResourceEnforcementMode, ResourceRequirements};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

fn worker_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_localhouse-worker-fixture"))
}

fn marker_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("localhouse-p2-{label}-{}.marker", Uuid::new_v4()))
}

async fn wait_for_spawned_message(
    supervisor: &ProcessSupervisor,
    id: Uuid,
) -> localhouse_rust_poc::supervisor::JobRecord {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(record) = supervisor.get(id).await
                && record.message == "Grandchild spawned"
            {
                return record;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker should confirm that its grandchild was spawned")
}

async fn wait_for_terminal(
    supervisor: &ProcessSupervisor,
    id: Uuid,
) -> localhouse_rust_poc::supervisor::JobRecord {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Some(record) = supervisor.get(id).await
                && record.status.is_terminal()
            {
                return record;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("job should reach a terminal state")
}

async fn wait_for_running(
    supervisor: &ProcessSupervisor,
    id: Uuid,
) -> localhouse_rust_poc::supervisor::JobRecord {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(record) = supervisor.get(id).await
                && record.status == JobStatus::Running
            {
                return record;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("job should reach the running state")
}

#[tokio::test]
async fn completes_and_reports_progress() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(3));

    let job = supervisor.submit_demo(200, 4).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(finished.status, JobStatus::Completed);
    assert_eq!(finished.progress_percent, 100);
    assert!(finished.containment.is_some());
    let limits = finished
        .resource_limits
        .expect("resource capability report should be present");
    if cfg!(target_os = "linux") {
        assert!(limits.backend == "linux_cgroup_v2" || limits.backend == "process_group_fallback");
    } else if cfg!(windows) {
        assert_eq!(limits.backend, "windows_job_object");
        if limits.applied {
            assert!(limits.memory_max.is_some());
            assert!(limits.cpu_max.is_some());
            assert!(limits.pids_max.is_some());
        }
    } else if cfg!(target_os = "macos") {
        assert_eq!(limits.backend, "macos_rlimit_cpu_time");
        assert!(limits.applied);
        assert!(limits.memory_max.is_none());
        assert!(limits.pids_max.is_none());
    }
}

#[tokio::test]
async fn can_cancel_running_process() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(10));

    let job = supervisor.submit_demo(3_000, 10).await.unwrap();
    sleep(Duration::from_millis(150)).await;
    supervisor.cancel(job.id).await.unwrap();

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Cancelled);
}

#[tokio::test]
async fn cancellation_terminates_grandchild_before_it_can_write() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(10));
    let marker = marker_path("cancel");
    let job = supervisor
        .submit_tree_probe(marker.clone(), 5_000, 1_500)
        .await
        .unwrap();

    wait_for_spawned_message(&supervisor, job.id).await;
    supervisor.cancel(job.id).await.unwrap();

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Cancelled);
    assert!(finished.containment.is_some());

    sleep(Duration::from_millis(1_700)).await;
    assert!(!marker.exists(), "grandchild survived cancellation");
}

#[tokio::test]
async fn timeout_terminates_grandchild_before_it_can_write() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(2));
    let marker = marker_path("timeout");
    let job = supervisor
        .submit_tree_probe(marker.clone(), 8_000, 3_000)
        .await
        .unwrap();

    wait_for_spawned_message(&supervisor, job.id).await;
    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::TimedOut);
    assert!(finished.containment.is_some());

    sleep(Duration::from_millis(3_200)).await;
    assert!(!marker.exists(), "grandchild survived timeout");
}

#[tokio::test]
async fn normal_parent_exit_still_closes_remaining_grandchild() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(5));
    let marker = marker_path("normal-exit");
    let job = supervisor
        .submit_tree_probe(marker.clone(), 200, 1_500)
        .await
        .unwrap();

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Completed);
    assert!(finished.containment.is_some());

    sleep(Duration::from_millis(1_700)).await;
    assert!(!marker.exists(), "grandchild survived normal parent exit");
}

#[tokio::test]
async fn rejects_when_outstanding_capacity_is_full() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 0, Duration::from_secs(10));

    let _job = supervisor.submit_demo(3_000, 10).await.unwrap();
    let result = supervisor.submit_demo(3_000, 10).await;

    assert!(matches!(result, Err(SubmitError::QueueFull)));
}

#[tokio::test]
async fn times_out_long_running_process() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_millis(150));

    let job = supervisor.submit_demo(2_000, 10).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(finished.status, JobStatus::TimedOut);
}

#[tokio::test]
async fn validates_demo_parameters() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(3));

    assert!(matches!(
        supervisor.submit_demo(99, 10).await,
        Err(SubmitError::InvalidDuration)
    ));
    assert!(matches!(
        supervisor.submit_demo(100, 0).await,
        Err(SubmitError::InvalidSteps)
    ));
}

#[tokio::test]
async fn graceful_shutdown_cancels_jobs_and_rejects_new_work() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(20));

    let job = supervisor.submit_demo(10_000, 10).await.unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            if supervisor
                .get(job.id)
                .await
                .is_some_and(|r| r.status == JobStatus::Running)
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("job should start");

    supervisor.shutdown(Duration::from_secs(5)).await.unwrap();

    let finished = supervisor.get(job.id).await.unwrap();
    assert_eq!(finished.status, JobStatus::Cancelled);
    assert_eq!(supervisor.outstanding_jobs().await, 0);
    assert!(supervisor.is_shutting_down());
    assert!(matches!(
        supervisor.submit_demo(100, 1).await,
        Err(SubmitError::ShuttingDown)
    ));
}

#[tokio::test]
async fn shutdown_drains_queued_jobs_too() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 2, Duration::from_secs(20));
    let first = supervisor.submit_demo(10_000, 10).await.unwrap();
    let second = supervisor.submit_demo(10_000, 10).await.unwrap();

    supervisor.shutdown(Duration::from_secs(5)).await.unwrap();

    assert!(supervisor.get(first.id).await.unwrap().status.is_terminal());
    assert!(
        supervisor
            .get(second.id)
            .await
            .unwrap()
            .status
            .is_terminal()
    );
    assert_eq!(supervisor.outstanding_jobs().await, 0);
}

#[tokio::test]
async fn queue_capacity_recovers_after_a_job_reaches_terminal_state() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(20));

    let first = supervisor.submit_demo(10_000, 10).await.unwrap();
    wait_for_running(&supervisor, first.id).await;

    let second = supervisor.submit_demo(10_000, 10).await.unwrap();
    assert_eq!(supervisor.outstanding_jobs().await, 2);
    assert!(matches!(
        supervisor.submit_demo(10_000, 10).await,
        Err(SubmitError::QueueFull)
    ));

    supervisor.cancel(first.id).await.unwrap();
    let first_finished = wait_for_terminal(&supervisor, first.id).await;
    assert_eq!(first_finished.status, JobStatus::Cancelled);
    assert_eq!(supervisor.outstanding_jobs().await, 1);

    let replacement = supervisor.submit_demo(10_000, 10).await.unwrap();
    assert_eq!(supervisor.outstanding_jobs().await, 2);

    supervisor.shutdown(Duration::from_secs(5)).await.unwrap();
    assert!(
        supervisor
            .get(second.id)
            .await
            .unwrap()
            .status
            .is_terminal()
    );
    assert!(
        supervisor
            .get(replacement.id)
            .await
            .unwrap()
            .status
            .is_terminal()
    );
    assert_eq!(supervisor.outstanding_jobs().await, 0);
}

#[tokio::test]
async fn concurrent_shutdown_calls_share_one_drain() {
    let supervisor = ProcessSupervisor::new(worker_path(), 2, 2, Duration::from_secs(20));
    let mut jobs = Vec::with_capacity(4);

    for _ in 0..4 {
        jobs.push(supervisor.submit_demo(10_000, 10).await.unwrap());
    }

    timeout(Duration::from_secs(5), async {
        loop {
            let mut running = 0;
            for job in &jobs {
                if supervisor
                    .get(job.id)
                    .await
                    .is_some_and(|record| record.status == JobStatus::Running)
                {
                    running += 1;
                }
            }
            if running == 2 {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both concurrent worker slots should become active");

    let shutdown_a = supervisor.clone();
    let shutdown_b = supervisor.clone();
    let shutdown_c = supervisor.clone();
    let (first, second, third, fourth) = tokio::join!(
        supervisor.shutdown(Duration::from_secs(5)),
        shutdown_a.shutdown(Duration::from_secs(5)),
        shutdown_b.shutdown(Duration::from_secs(5)),
        shutdown_c.shutdown(Duration::from_secs(5)),
    );

    assert!(first.is_ok(), "first shutdown caller: {first:?}");
    assert!(second.is_ok(), "second shutdown caller: {second:?}");
    assert!(third.is_ok(), "third shutdown caller: {third:?}");
    assert!(fourth.is_ok(), "fourth shutdown caller: {fourth:?}");

    for job in jobs {
        let finished = wait_for_terminal(&supervisor, job.id).await;
        assert_eq!(finished.status, JobStatus::Cancelled);
    }
    assert_eq!(supervisor.outstanding_jobs().await, 0);
    assert!(supervisor.is_shutting_down());
}

#[tokio::test]
async fn shutdown_deadline_expiry_reports_error_and_background_cleanup_finishes() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(20));
    let job = supervisor.submit_demo(10_000, 10).await.unwrap();
    wait_for_running(&supervisor, job.id).await;

    let result = supervisor.shutdown(Duration::ZERO).await;
    assert!(
        matches!(result, Err(SubmitError::ShuttingDown)),
        "zero shutdown deadline should report expiration: {result:?}"
    );
    assert!(supervisor.is_shutting_down());
    assert!(matches!(
        supervisor.submit_demo(100, 1).await,
        Err(SubmitError::ShuttingDown)
    ));

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Cancelled);
    assert_eq!(supervisor.outstanding_jobs().await, 0);
}

#[tokio::test]


#[tokio::test]
async fn shutdown_deadline_error_does_not_leave_a_grandchild_running() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(20));
    let marker = marker_path("shutdown-deadline-tree");
    let job = supervisor
        .submit_tree_probe(marker.clone(), 8_000, 1_800)
        .await
        .unwrap();

    wait_for_spawned_message(&supervisor, job.id).await;

    let result = supervisor.shutdown(Duration::ZERO).await;
    assert!(
        matches!(result, Err(SubmitError::ShuttingDown)),
        "zero shutdown deadline should be reported to the caller: {result:?}"
    );

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Cancelled);
    assert_eq!(supervisor.outstanding_jobs().await, 0);

    sleep(Duration::from_millis(2_000)).await;
    assert!(
        !marker.exists(),
        "grandchild wrote its marker after shutdown deadline expiry"
    );
}

async fn resource_policy_exposes_bounded_defaults() {
    let supervisor = ProcessSupervisor::new(worker_path(), 3, 4, Duration::from_secs(5));
    let policy = supervisor.resource_policy();
    assert_eq!(policy.max_concurrent_jobs, 3);
    assert_eq!(policy.max_outstanding_jobs, 7);
    assert_eq!(policy.max_progress_line_bytes, 16 * 1024);
    assert_eq!(policy.max_stderr_bytes, 256 * 1024);
    assert_eq!(policy.job_memory_max_bytes, 1024 * 1024 * 1024);
    assert_eq!(policy.job_cpu_quota, "200000 100000");
    assert_eq!(policy.job_pids_max, 64);
    assert_eq!(policy.macos_cpu_time_soft_limit_secs, 60);
    assert_eq!(policy.macos_cpu_time_hard_limit_secs, 60);
}

#[tokio::test]
async fn large_output_streams_do_not_deadlock_and_stderr_excerpt_is_bounded() {
    use localhouse_rust_poc::supervisor::MAX_STDERR_BYTES;

    const OUTPUT_BYTES: usize = 16 * 1024 * 1024;

    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(15));

    let job = supervisor
        .submit_output_flood(OUTPUT_BYTES, OUTPUT_BYTES)
        .await
        .unwrap();

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Completed);
    let excerpt = finished
        .stderr_excerpt
        .expect("stderr excerpt should be present");
    assert_eq!(excerpt.len(), MAX_STDERR_BYTES);
    assert!(excerpt.bytes().all(|byte| byte == b'E'));
    assert_eq!(finished.progress_percent, 100);
}

#[tokio::test]
async fn bounded_resource_probe_completes_without_exceeding_safe_fixture_limits() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(5));
    let job = supervisor.submit_resource_probe(8, 100, 2).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Completed);
    assert!(finished.resource_limits.is_some());
}

/// Destructive-by-design stress verification is opt-in and never runs on ordinary CI.
/// Run only on a disposable host with sufficient RAM and process capacity.
#[tokio::test]
async fn opt_in_resource_exhaustion_probe_reports_enforcement_capability() {
    if std::env::var("LOCALHOUSE_RUN_RESOURCE_STRESS").as_deref() != Ok("1") {
        return;
    }

    let supervisor = ProcessSupervisor::new(worker_path(), 1, 0, Duration::from_secs(15));
    let job = supervisor
        .submit_resource_probe(1200, 2500, 80)
        .await
        .unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;
    let limits = finished
        .resource_limits
        .expect("resource capability report");

    // A completed job is not proof of exhaustion enforcement. The backend must
    // first report that all configured controls were applied.
    if limits.applied {
        assert!(
            limits.memory_max.is_some() || limits.pids_max.is_some(),
            "{}",
            limits.detail
        );
    }
}

/// Real OS quota tests are opt-in because they intentionally approach the
/// configured 1 GiB memory and 64-process limits. Run only on a disposable host.
#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn opt_in_memory_quota_exhaustion_is_observable() {
    if std::env::var("LOCALHOUSE_RUN_RESOURCE_STRESS").as_deref() != Ok("1") {
        return;
    }

    let supervisor = ProcessSupervisor::new(worker_path(), 1, 0, Duration::from_secs(30))
        .with_resource_enforcement(
            ResourceEnforcementMode::Strict,
            ResourceRequirements {
                memory: true,
                cpu: false,
                process_count: false,
            },
        );
    let job = supervisor.submit_resource_probe(1100, 0, 0).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;
    let limits = finished
        .resource_limits
        .expect("resource capability report");

    if limits.memory_status != ResourceLimitStatus::Applied {
        #[cfg(target_os = "linux")]
        {
            assert_eq!(finished.status, JobStatus::Failed);
            assert_eq!(
                finished.progress_percent, 0,
                "strict mode must keep the worker gated"
            );
            println!(
                "SKIP: delegated cgroup v2 memory controller unavailable; worker was not released: {}",
                limits.detail
            );
            return;
        }
        #[cfg(windows)]
        panic!(
            "Windows Job Object memory limit must be applied for this opt-in test: {}",
            limits.detail
        );
    }

    assert_eq!(
        finished.status,
        JobStatus::Failed,
        "worker exceeded the configured memory quota but was not stopped: {}",
        limits.detail
    );
    let accounting = limits.accounting.expect("OS memory accounting snapshot");
    #[cfg(target_os = "linux")]
    assert!(
        accounting.linux_memory_max_events_delta.unwrap_or_default() > 0
            || accounting.linux_memory_oom_events_delta.unwrap_or_default() > 0
            || accounting
                .linux_memory_oom_kill_events_delta
                .unwrap_or_default()
                > 0,
        "cgroup memory events did not change across the probe: {}",
        limits.detail
    );
    #[cfg(windows)]
    {
        assert_eq!(
            finished.exit_code,
            Some(11),
            "worker should report a rejected memory allocation: {}",
            limits.detail
        );
        assert!(
            accounting.peak_job_memory_bytes.unwrap_or_default() >= 900 * 1024 * 1024,
            "Job Object peak memory did not approach the 1 GiB limit: {}",
            limits.detail
        );
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn opt_in_process_count_quota_rejects_excess_children() {
    if std::env::var("LOCALHOUSE_RUN_RESOURCE_STRESS").as_deref() != Ok("1") {
        return;
    }

    let supervisor = ProcessSupervisor::new(worker_path(), 1, 0, Duration::from_secs(30))
        .with_resource_enforcement(
            ResourceEnforcementMode::Strict,
            ResourceRequirements {
                memory: false,
                cpu: false,
                process_count: true,
            },
        );
    let job = supervisor.submit_resource_probe(0, 0, 80).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;
    let limits = finished
        .resource_limits
        .expect("resource capability report");

    if limits.pids_status != ResourceLimitStatus::Applied {
        #[cfg(target_os = "linux")]
        {
            assert_eq!(finished.status, JobStatus::Failed);
            assert_eq!(
                finished.progress_percent, 0,
                "strict mode must keep the worker gated"
            );
            println!(
                "SKIP: delegated cgroup v2 pids controller unavailable; worker was not released: {}",
                limits.detail
            );
            return;
        }
        #[cfg(windows)]
        panic!(
            "Windows Job Object active-process limit must be applied for this opt-in test: {}",
            limits.detail
        );
    }

    assert_eq!(
        finished.status,
        JobStatus::Failed,
        "worker spawned beyond the configured process quota: {}",
        limits.detail
    );
    assert_eq!(
        finished.exit_code,
        Some(9),
        "fixture must report quota-rejected child spawn"
    );
    let accounting = limits
        .accounting
        .expect("OS process-count accounting snapshot");
    #[cfg(target_os = "linux")]
    assert!(
        accounting.linux_pids_max_events_delta.unwrap_or_default() > 0,
        "cgroup pids.events max counter did not increase: {}",
        limits.detail
    );
    #[cfg(windows)]
    assert!(
        accounting.total_processes.unwrap_or_default() >= 64,
        "Job Object accounting did not observe the process quota boundary: {}",
        limits.detail
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn strict_mode_rejects_unsupported_memory_before_worker_release() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(5))
        .with_resource_enforcement(
            ResourceEnforcementMode::Strict,
            ResourceRequirements {
                memory: true,
                cpu: false,
                process_count: false,
            },
        );

    let job = supervisor.submit_demo(200, 1).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(finished.status, JobStatus::Failed);
    assert!(finished.message.contains("memory"));
    assert_eq!(
        finished.progress_percent, 0,
        "worker workload must not start"
    );
    let limits = finished
        .resource_limits
        .expect("resource capability report");
    assert_eq!(limits.memory_status, ResourceLimitStatus::NotSupported);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn strict_mode_accepts_supported_cpu_only_requirement_on_macos() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(5))
        .with_resource_enforcement(
            ResourceEnforcementMode::Strict,
            ResourceRequirements::cpu_only(),
        );

    let job = supervisor.submit_demo(200, 1).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(finished.status, JobStatus::Completed);
    let limits = finished
        .resource_limits
        .expect("resource capability report");
    assert_eq!(limits.cpu_status, ResourceLimitStatus::Applied);
    assert_eq!(limits.memory_status, ResourceLimitStatus::NotSupported);
    assert_eq!(limits.pids_status, ResourceLimitStatus::NotSupported);
}

#[cfg(windows)]
#[tokio::test]
async fn windows_job_object_accounting_reports_worker_usage() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 0, Duration::from_secs(10));
    let job = supervisor.submit_resource_probe(8, 200, 2).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(
        finished.status,
        JobStatus::Completed,
        "{}",
        finished.message
    );
    let limits = finished
        .resource_limits
        .expect("resource capability report");
    assert_eq!(limits.backend, "windows_job_object");
    assert!(limits.applied, "{}", limits.detail);

    let accounting = limits
        .accounting
        .expect("Windows Job Object accounting snapshot should be present");
    assert!(
        accounting.peak_job_memory_bytes.unwrap_or_default() > 0,
        "peak job memory should be reported: {}",
        limits.detail
    );
    assert!(
        accounting.total_processes.unwrap_or_default() >= 3,
        "worker and two probe children should be counted: {}",
        limits.detail
    );
    assert!(
        accounting.total_user_time_100ns.unwrap_or_default() > 0,
        "user CPU time should be reported: {}",
        limits.detail
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn rlimit_cpu_soft_limit_emits_sigxcpu_telemetry() {
    let supervisor = ProcessSupervisor::new(worker_path(), 1, 0, Duration::from_secs(15))
        .with_macos_cpu_time_limits(2, 4)
        .expect("valid test RLIMIT_CPU budget");

    let job = supervisor.submit_rlimit_cpu_probe(10_000).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(
        finished.status,
        JobStatus::Completed,
        "{}",
        finished.message
    );
    let limits = finished
        .resource_limits
        .expect("resource capability report");
    assert_eq!(limits.backend, "macos_rlimit_cpu_time");
    assert_eq!(limits.cpu_status, ResourceLimitStatus::Applied);
    assert_eq!(
        limits.cpu_max.as_deref(),
        Some("2s_soft/4s_hard_cpu_time_budget")
    );
    assert!(
        limits.detail.contains("SIGXCPU"),
        "OS soft CPU-time signal was not reported: {}",
        limits.detail
    );
}

/// Aborting the async task that owns a process tree must drop the tree guard.
/// This is deliberately separate from API cancellation and graceful shutdown.
#[tokio::test]
async fn aborting_task_drops_process_tree_and_kills_descendants() {
    use std::process::Stdio;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        process::Command,
        sync::oneshot,
    };

    let marker = marker_path("task-abort");
    let marker_arg = marker.to_string_lossy().into_owned();
    let worker = worker_path();
    let (ready_tx, ready_rx) = oneshot::channel::<()>();

    let task = tokio::spawn(async move {
        let mut command = Command::new(worker);
        command
            .args([
                "--spawn-grandchild-marker",
                marker_arg.as_str(),
                "--parent-duration-ms",
                "5000",
                "--grandchild-delay-ms",
                "1200",
                "--wait-for-release",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let (mut child, mut tree) = localhouse_rust_poc::process_tree::spawn(&mut command)
            .expect("spawn a contained worker tree");

        let mut release = child.stdin.take().expect("worker release pipe");
        release.write_all(b"R").await.expect("release worker");
        release.shutdown().await.expect("close release pipe");
        drop(release);

        let stdout = child.stdout.take().expect("worker stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .expect("read worker readiness");
        assert!(
            line.contains("Grandchild spawned"),
            "worker did not confirm descendant startup: {line}"
        );
        let _ = ready_tx.send(());

        // Keep the tree guard alive inside this task until the test aborts it.
        let _ = tree.wait_timeout(&mut child, Duration::from_secs(30)).await;
    });

    timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("worker should reach the descendant-ready state")
        .expect("worker task should signal readiness");

    task.abort();
    let aborted = task.await.expect_err("task should report an aborted join");
    assert!(aborted.is_cancelled());

    sleep(Duration::from_millis(1500)).await;
    assert!(
        !marker.exists(),
        "grandchild survived after the task-owned process tree was dropped"
    );
}

/// EOF on the private guardian lease must kill the anchored process group.
/// The guardian is a group member, so the PGID stays reserved until the kill.
#[cfg(unix)]
#[tokio::test]
async fn guardian_lease_eof_kills_worker_and_grandchild_process_group() {
    use std::process::Stdio;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        process::Command,
    };

    use localhouse_rust_poc::guardian::ProcessGroupGuardian;

    let marker = marker_path("guardian-lease-eof");
    let marker_arg = marker.to_string_lossy().into_owned();
    let mut command = Command::new(worker_path());
    command
        .args([
            "--spawn-grandchild-marker",
            marker_arg.as_str(),
            "--parent-duration-ms",
            "5000",
            "--grandchild-delay-ms",
            "1200",
            "--wait-for-release",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0);

    let mut worker = command.spawn().expect("spawn worker process group");
    let worker_pid = worker.id().expect("worker PID");
    let mut guardian = ProcessGroupGuardian::spawn(worker_pid, Uuid::new_v4())
        .await
        .expect("guardian should join and acknowledge the worker process group");

    let mut release = worker.stdin.take().expect("worker release pipe");
    release.write_all(b"R").await.expect("release worker");
    release.shutdown().await.expect("close worker release pipe");
    drop(release);

    let stdout = worker.stdout.take().expect("worker stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("worker should announce descendant startup")
        .expect("read worker output");
    assert!(
        line.contains("Grandchild spawned"),
        "worker did not start its descendant: {line}"
    );

    guardian.close_lease();

    let worker_status = timeout(Duration::from_secs(3), worker.wait())
        .await
        .expect("worker should be killed after lease EOF")
        .expect("wait for worker");
    assert!(
        worker_status.code().is_none(),
        "worker exited normally instead of being killed: {worker_status}"
    );

    let guardian_status = timeout(Duration::from_secs(3), guardian.wait())
        .await
        .expect("guardian should be killed as a member of its anchored group")
        .expect("wait for guardian");
    assert!(
        guardian_status.code().is_none(),
        "guardian should be terminated by the process-group kill: {guardian_status}"
    );

    sleep(Duration::from_millis(1500)).await;
    assert!(
        !marker.exists(),
        "grandchild survived after the guardian lease was closed"
    );
}

/// Terminating the process that owns ProcessSupervisor must trigger either the
/// per-job Unix guardian lease or the native Windows Job Object kill-on-close.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn abrupt_owner_process_exit_stops_worker_and_grandchild() {
    use std::process::Stdio;
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        process::Command,
    };

    let marker = marker_path("owner-process-exit");
    let mut owner = Command::new(env!("CARGO_BIN_EXE_localhouse-owner-crash-fixture"));
    owner
        .arg(&marker)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut owner = owner.spawn().expect("spawn disposable supervisor owner");
    let stdout = owner.stdout.take().expect("owner readiness stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();

    let readiness = timeout(Duration::from_secs(12), reader.read_line(&mut line))
        .await
        .expect("owner should report that its worker and grandchild are active");
    assert!(
        readiness.expect("read owner readiness") > 0,
        "owner exited before readiness"
    );

    let fields: Vec<&str> = line.split_whitespace().collect();
    assert!(
        fields.len() == 4 && fields[0] == "LOCALHOUSE-OWNER-CRASH/1" && fields[1] == "READY",
        "invalid owner readiness response: {line:?}"
    );
    let backend = fields[2];

    #[cfg(target_os = "linux")]
    if backend == "linux_cgroup_v2" {
        let status = timeout(Duration::from_secs(8), owner.wait())
            .await
            .expect("cgroup safe-skip fixture should finish cleanup")
            .expect("wait for cgroup safe-skip fixture");
        assert!(
            status.success(),
            "cgroup safe-skip fixture failed: {status}"
        );
        assert!(
            marker.exists(),
            "safe-skip path should let the bounded grandchild marker complete"
        );
        let _ = std::fs::remove_file(&marker);
        println!("SKIP: delegated cgroup v2 owner-crash recovery is a separate host-specific test");
        return;
    }

    #[cfg(windows)]
    assert_eq!(backend, "windows_job_object");
    #[cfg(target_os = "macos")]
    assert_eq!(backend, "unix_process_group");
    #[cfg(target_os = "linux")]
    assert_eq!(backend, "unix_process_group");

    // This is deliberately a hard process termination, not HTTP cancellation,
    // graceful shutdown, or dropping an in-process supervisor future.
    owner
        .kill()
        .await
        .expect("forcibly terminate supervisor owner process");
    let owner_status = timeout(Duration::from_secs(5), owner.wait())
        .await
        .expect("owner process should terminate")
        .expect("wait for terminated owner");
    assert!(
        !owner_status.success(),
        "owner process should not finish gracefully: {owner_status}"
    );

    sleep(Duration::from_millis(2_500)).await;
    assert!(
        !marker.exists(),
        "worker grandchild survived abrupt owner process termination using backend {backend}"
    );
}

/// Exercise the real Axum server entry point, with a test-only HTTP route,
/// and forcibly terminate the server while an HTTP-submitted process tree runs.
#[tokio::test]
async fn abrupt_axum_server_exit_stops_http_submitted_worker_and_grandchild() {
    use std::{net::SocketAddr, process::Stdio};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        process::Command,
    };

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

    // Reserve a loopback port, then release it before launching the server.
    let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);

    let mut server_command = Command::new(env!("CARGO_BIN_EXE_localhouse-server"));
    server_command
        .env("LOCALHOUSE_BIND_ADDR", address.to_string())
        .env("LOCALHOUSE_ENABLE_TEST_ENDPOINTS", "1")
        .env("RUST_LOG", "error")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut server = server_command
        .spawn()
        .expect("spawn LocalHouse Axum server");

    timeout(Duration::from_secs(8), async {
        loop {
            if let Ok((200, _)) = http_json(address, "GET", "/health", None).await {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Axum server should start and answer health checks");

    let marker = marker_path("axum-owner-exit");
    let payload = serde_json::json!({
        "marker_path": marker.to_string_lossy(),
        "parent_duration_ms": 8_000,
        "grandchild_delay_ms": 2_000
    })
    .to_string();
    let (submit_status, submitted) = http_json(address, "POST", "/jobs/test-tree", Some(&payload))
        .await
        .expect("submit process-tree job through HTTP");
    assert_eq!(submit_status, 200, "HTTP submit response: {submitted}");
    let job_id = submitted["id"].as_str().expect("submitted job id");

    let record = timeout(Duration::from_secs(8), async {
        loop {
            if let Ok((200, job)) =
                http_json(address, "GET", &format!("/jobs/{job_id}"), None).await
            {
                if job["message"] == "Grandchild spawned" {
                    break job;
                }
                if job["status"] == "failed" {
                    panic!("HTTP-submitted job failed before descendant startup: {job}");
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("HTTP-submitted worker should confirm that its grandchild is active");

    let backend = record["containment"]["backend"]
        .as_str()
        .unwrap_or("unknown");

    #[cfg(target_os = "linux")]
    if backend == "linux_cgroup_v2" {
        let (cancel_status, _) = http_json(address, "DELETE", &format!("/jobs/{job_id}"), None)
            .await
            .expect("cancel cgroup job before safe skip");
        assert_eq!(cancel_status, 202);
        let terminal = timeout(Duration::from_secs(5), async {
            loop {
                if let Ok((200, job)) =
                    http_json(address, "GET", &format!("/jobs/{job_id}"), None).await
                    && matches!(
                        job["status"].as_str(),
                        Some("cancelled" | "completed" | "failed" | "timed_out")
                    )
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            terminal.is_ok(),
            "cgroup job should be cleaned before safe skip"
        );
        assert!(
            !marker.exists(),
            "safe-skip cancellation must stop the grandchild"
        );
        server
            .kill()
            .await
            .expect("stop idle test server after cgroup safe skip");
        let _ = server.wait().await;
        println!(
            "SKIP: delegated cgroup v2 Axum owner-crash recovery needs a separate host-specific test"
        );
        return;
    }

    #[cfg(target_os = "linux")]
    assert_eq!(backend, "unix_process_group");
    #[cfg(target_os = "macos")]
    assert_eq!(backend, "unix_process_group");
    #[cfg(windows)]
    assert_eq!(backend, "windows_job_object");

    server
        .kill()
        .await
        .expect("forcibly terminate the real Axum server process");
    let status = timeout(Duration::from_secs(5), server.wait())
        .await
        .expect("Axum server process should terminate")
        .expect("wait for terminated Axum server");
    assert!(
        !status.success(),
        "Axum server should not shut down gracefully: {status}"
    );

    sleep(Duration::from_millis(2_500)).await;
    assert!(
        !marker.exists(),
        "HTTP-submitted worker grandchild survived abrupt Axum server termination using backend {backend}"
    );
}
