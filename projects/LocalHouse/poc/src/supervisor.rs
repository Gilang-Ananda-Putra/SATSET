use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    sync::{Mutex, Semaphore, oneshot},
};
use uuid::Uuid;

use crate::process_tree::{self, Backend, Escapes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus { Queued, Running, Completed, Failed, Cancelled, TimedOut }

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainmentInfo {
    pub backend: String,
    pub escapes: String,
    pub stops_on_owner_crash: bool,
    pub fallback: Option<String>,
}

impl From<child_tree::Containment> for ContainmentInfo {
    fn from(value: child_tree::Containment) -> Self {
        let backend = match value.backend {
            Backend::JobObject => "windows_job_object",
            Backend::Cgroup => "linux_cgroup_v2",
            Backend::ProcessGroup => "unix_process_group",
            _ => "unknown",
        };
        let escapes = match value.escapes {
            Escapes::All => "none",
            Escapes::AllExceptSpawnRace => "all_except_linux_cgroup_spawn_race",
            Escapes::NotStopped => "descendants_can_escape_process_group",
            _ => "unknown",
        };
        Self {
            backend: backend.into(),
            escapes: escapes.into(),
            stops_on_owner_crash: value.stops_on_owner_crash,
            fallback: value.fallback.map(|reason| format!("{reason:?}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: Uuid,
    pub status: JobStatus,
    pub progress_percent: u8,
    pub message: String,
    pub exit_code: Option<i32>,
    pub containment: Option<ContainmentInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError { QueueFull, InvalidDuration, InvalidSteps, NotFound, AlreadyFinished }

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for SubmitError {}

struct JobControl { record: JobRecord, cancel: Option<oneshot::Sender<()>> }
struct Inner { jobs: HashMap<Uuid, JobControl>, outstanding: usize }

#[derive(Clone)]
pub struct ProcessSupervisor {
    worker: Arc<PathBuf>,
    max_concurrent: Arc<Semaphore>,
    max_outstanding: usize,
    timeout: Duration,
    inner: Arc<Mutex<Inner>>,
}

impl ProcessSupervisor {
    pub fn new(worker: PathBuf, max_concurrent: usize, max_queued: usize, timeout: Duration) -> Self {
        let concurrency = max_concurrent.max(1);
        Self {
            worker: Arc::new(worker),
            max_concurrent: Arc::new(Semaphore::new(concurrency)),
            max_outstanding: concurrency.saturating_add(max_queued),
            timeout,
            inner: Arc::new(Mutex::new(Inner { jobs: HashMap::new(), outstanding: 0 })),
        }
    }

    pub async fn submit_demo(&self, duration_ms: u64, steps: u8) -> Result<JobRecord, SubmitError> {
        if duration_ms < 100 { return Err(SubmitError::InvalidDuration); }
        if steps == 0 { return Err(SubmitError::InvalidSteps); }
        self.submit_args(vec![
            "--duration-ms".into(), duration_ms.to_string(),
            "--steps".into(), steps.to_string(),
        ]).await
    }

    /// POC-only probe: the worker starts a delayed grandchild and exits.
    /// The supervisor must remove the grandchild before reporting completion.
    pub async fn submit_tree_probe(
        &self,
        marker_path: PathBuf,
        grandchild_delay_ms: u64,
    ) -> Result<JobRecord, SubmitError> {
        self.submit_args(vec![
            "--spawn-grandchild-marker".into(),
            marker_path.to_string_lossy().into_owned(),
            "--grandchild-delay-ms".into(),
            grandchild_delay_ms.to_string(),
        ]).await
    }

    async fn submit_args(&self, args: Vec<String>) -> Result<JobRecord, SubmitError> {
        let id = Uuid::new_v4();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().await;
            if inner.outstanding >= self.max_outstanding { return Err(SubmitError::QueueFull); }
            inner.outstanding += 1;
            inner.jobs.insert(id, JobControl {
                record: JobRecord {
                    id,
                    status: JobStatus::Queued,
                    progress_percent: 0,
                    message: "Queued".into(),
                    exit_code: None,
                    containment: None,
                },
                cancel: Some(cancel_tx),
            });
        }

        let this = self.clone();
        tokio::spawn(async move { this.run_job(id, args, cancel_rx).await; });
        self.get(id).await.ok_or(SubmitError::NotFound)
    }

    pub async fn get(&self, id: Uuid) -> Option<JobRecord> {
        self.inner.lock().await.jobs.get(&id).map(|job| job.record.clone())
    }

    pub async fn cancel(&self, id: Uuid) -> Result<(), SubmitError> {
        let sender = {
            let mut inner = self.inner.lock().await;
            let job = inner.jobs.get_mut(&id).ok_or(SubmitError::NotFound)?;
            if job.record.status.is_terminal() { return Err(SubmitError::AlreadyFinished); }
            job.cancel.take()
        };
        if let Some(sender) = sender { let _ = sender.send(()); }
        Ok(())
    }

    async fn update(
        &self,
        id: Uuid,
        status: Option<JobStatus>,
        progress: Option<u8>,
        message: Option<String>,
        exit_code: Option<i32>,
        containment: Option<ContainmentInfo>,
    ) {
        let mut inner = self.inner.lock().await;
        let mut became_terminal = false;
        if let Some(job) = inner.jobs.get_mut(&id) {
            if let Some(value) = status {
                became_terminal = value.is_terminal() && !job.record.status.is_terminal();
                job.record.status = value;
            }
            if let Some(value) = progress { job.record.progress_percent = value.min(100); }
            if let Some(value) = message { job.record.message = value; }
            if let Some(value) = exit_code { job.record.exit_code = Some(value); }
            if let Some(value) = containment { job.record.containment = Some(value); }
        }
        if became_terminal { inner.outstanding = inner.outstanding.saturating_sub(1); }
    }

    async fn run_job(&self, id: Uuid, args: Vec<String>, mut cancel_rx: oneshot::Receiver<()>) {
        let permit = tokio::select! {
            _ = &mut cancel_rx => {
                self.update(id, Some(JobStatus::Cancelled), None, Some("Cancelled while queued".into()), None, None).await;
                return;
            }
            result = self.max_concurrent.clone().acquire_owned() => match result {
                Ok(permit) => permit,
                Err(_) => {
                    self.update(id, Some(JobStatus::Failed), None, Some("Supervisor is shutting down".into()), None, None).await;
                    return;
                }
            }
        };

        self.update(id, Some(JobStatus::Running), None, Some("Worker starting".into()), None, None).await;
        let mut command = Command::new(self.worker.as_ref());
        command.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let (mut child, tree) = match process_tree::spawn(&mut command) {
            Ok(pair) => pair,
            Err(error) => {
                self.update(id, Some(JobStatus::Failed), None, Some(format!("Failed to establish process containment: {error}")), None, None).await;
                drop(permit);
                return;
            }
        };
        let containment = ContainmentInfo::from(tree.containment());
        self.update(id, None, None, Some(format!("Worker started using {}", containment.backend)), None, Some(containment.clone())).await;

        let stdout_task = child.stdout.take().map(|stdout| {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) {
                        let mut state = inner.lock().await;
                        if let Some(job) = state.jobs.get_mut(&id) {
                            if let Some(progress) = value.get("progress_percent").and_then(|v| v.as_u64()) {
                                job.record.progress_percent = progress.min(100) as u8;
                            }
                            if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
                                job.record.message = message.to_owned();
                            }
                        }
                    }
                }
            })
        });

        let stderr_task = child.stderr.take().map(|stderr| tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buffer = [0_u8; 4096];
            loop {
                match reader.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }));

        enum Trigger { Cancelled, Wait(std::io::Result<Option<std::process::ExitStatus>>) }
        let trigger = tokio::select! {
            _ = &mut cancel_rx => Trigger::Cancelled,
            result = async {
                let mut tree = tree;
                let result = tree.wait_timeout(&mut child, self.timeout).await;
                (tree, result)
            } => {
                // The wait returned, but we still own the process tree and
                // must close it before exposing a terminal job status.
                let (tree, result) = result;
                let close_result = tree.close(&mut child).await;
                Trigger::Wait(match (result, close_result) {
                    (Ok(status), Ok(())) => Ok(status),
                    (Err(error), _) => Err(error),
                    (Ok(_), Err(error)) => Err(error),
                })
            }
        };

        // Cancellation drops the wait future, not the process-tree guard.
        // The tree is kept outside the select below in the next implementation.
        let (outcome, exit_code, message) = match trigger {
            Trigger::Cancelled => {
                (JobStatus::Cancelled, None, "Cancelled".to_string())
            }
            Trigger::Wait(Ok(Some(status))) if status.success() => {
                (JobStatus::Completed, status.code(), "Completed; process tree closed".into())
            }
            Trigger::Wait(Ok(Some(status))) => {
                (JobStatus::Failed, status.code(), format!("Worker exited unsuccessfully: {status}"))
            }
            Trigger::Wait(Ok(None)) => {
                (JobStatus::TimedOut, None, "Timed out; process tree closed".into())
            }
            Trigger::Wait(Err(error)) => {
                (JobStatus::Failed, None, format!("Process-tree wait/cleanup failed: {error}"))
            }
        };

        if let Some(task) = stdout_task { let _ = task.await; }
        if let Some(task) = stderr_task { let _ = task.await; }
        self.update(id, Some(outcome), None, Some(message), exit_code, Some(containment)).await;
        drop(permit);
    }
}
