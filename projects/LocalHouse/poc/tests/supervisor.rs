use std::{path::PathBuf, time::Duration};

use localhouse_rust_poc::supervisor::{JobStatus, ProcessSupervisor, SubmitError};
use tokio::time::{sleep, timeout};

fn worker_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_localhouse-worker-fixture"))
}

async fn wait_for_terminal(
    supervisor: &ProcessSupervisor,
    id: uuid::Uuid,
) -> localhouse_rust_poc::supervisor::JobRecord {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(record) = supervisor.get(id).await {
                if record.status.is_terminal() {
                    return record;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("job should reach a terminal state")
}

#[tokio::test]
async fn completes_and_reports_progress() {
    let supervisor = ProcessSupervisor::new(
        worker_path(),
        1,
        2,
        Duration::from_secs(3),
    );

    let job = supervisor.submit_demo(200, 4).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(finished.status, JobStatus::Completed);
    assert_eq!(finished.progress_percent, 100);
}

#[tokio::test]
async fn can_cancel_running_process() {
    let supervisor = ProcessSupervisor::new(
        worker_path(),
        1,
        2,
        Duration::from_secs(10),
    );

    let job = supervisor.submit_demo(3_000, 10).await.unwrap();
    sleep(Duration::from_millis(150)).await;
    supervisor.cancel(job.id).await.unwrap();

    let finished = wait_for_terminal(&supervisor, job.id).await;
    assert_eq!(finished.status, JobStatus::Cancelled);
}

#[tokio::test]
async fn rejects_when_outstanding_capacity_is_full() {
    let supervisor = ProcessSupervisor::new(
        worker_path(),
        1,
        0,
        Duration::from_secs(10),
    );

    let _job = supervisor.submit_demo(3_000, 10).await.unwrap();
    let result = supervisor.submit_demo(3_000, 10).await;

    assert_eq!(result, Err(SubmitError::QueueFull));
}

#[tokio::test]
async fn times_out_long_running_process() {
    let supervisor = ProcessSupervisor::new(
        worker_path(),
        1,
        1,
        Duration::from_millis(150),
    );

    let job = supervisor.submit_demo(2_000, 10).await.unwrap();
    let finished = wait_for_terminal(&supervisor, job.id).await;

    assert_eq!(finished.status, JobStatus::TimedOut);
}

#[tokio::test]
async fn validates_demo_parameters() {
    let supervisor = ProcessSupervisor::new(
        worker_path(),
        1,
        1,
        Duration::from_secs(3),
    );

    assert_eq!(
        supervisor.submit_demo(99, 10).await,
        Err(SubmitError::InvalidDuration)
    );
    assert_eq!(
        supervisor.submit_demo(100, 0).await,
        Err(SubmitError::InvalidSteps)
    );
}
