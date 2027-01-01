use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    sync::{Mutex, Semaphore, oneshot},
    time::timeout,
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus { Queued, Running, Completed, Failed, Cancelled, TimedOut }

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: Uuid,
    pub status: JobStatus,
    pub progress_percent: u8,
    pub message: String,
    pub exit_code: Option<i32>,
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
        let id = Uuid::new_v4();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().await;
            if inner.outstanding >= self.max_outstanding { return Err(SubmitError::QueueFull); }
            inner.outstanding += 1;
            inner.jobs.insert(id, JobControl {
                record: JobRecord { id, status: JobStatus::Queued, progress_percent: 0, message: "Queued".into(), exit_code: None },
                cancel: Some(cancel_tx),
            });
        }
        let this = self.clone();
        tokio::spawn(async move { this.run_job(id, duration_ms, steps, cancel_rx).await; });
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

    async fn update(&self, id: Uuid, status: Option<JobStatus>, progress: Option<u8>, message: Option<String>, exit_code: Option<i32>) {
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
        }
        if became_terminal { inner.outstanding = inner.outstanding.saturating_sub(1); }
    }

    async fn run_job(&self, id: Uuid, duration_ms: u64, steps: u8, mut cancel_rx: oneshot::Receiver<()>) {
        let permit = tokio::select! {
            _ = &mut cancel_rx => {
                self.update(id, Some(JobStatus::Cancelled), None, Some("Cancelled while queued".into()), None).await;
                return;
            }
            result = self.max_concurrent.clone().acquire_owned() => match result {
                Ok(permit) => permit,
                Err(_) => {
                    self.update(id, Some(JobStatus::Failed), None, Some("Supervisor is shutting down".into()), None).await;
                    return;
                }
            }
        };

        self.update(id, Some(JobStatus::Running), None, Some("Worker started".into()), None).await;
        let mut child = match Command::new(self.worker.as_ref())
            .arg("--duration-ms").arg(duration_ms.to_string())
            .arg("--steps").arg(steps.to_string())
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .kill_on_drop(true).spawn() {
                Ok(child) => child,
                Err(error) => {
                    self.update(id, Some(JobStatus::Failed), None, Some(format!("Failed to spawn worker: {error}")), None).await;
                    drop(permit);
                    return;
                }
            };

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

        let (outcome, exit_code) = tokio::select! {
            _ = &mut cancel_rx => {
                let _ = child.kill().await;
                let status = child.wait().await.ok();
                (JobStatus::Cancelled, status.and_then(|s| s.code()))
            }
            result = timeout(self.timeout, child.wait()) => match result {
                Ok(Ok(status)) if status.success() => (JobStatus::Completed, status.code()),
                Ok(Ok(status)) => {
                    self.update(id, None, None, Some(format!("Worker exited: {status}")), status.code()).await;
                    (JobStatus::Failed, status.code())
                }
                Ok(Err(error)) => {
                    self.update(id, None, None, Some(format!("Worker wait failed: {error}")), None).await;
                    (JobStatus::Failed, None)
                }
                Err(_) => {
                    let _ = child.kill().await;
                    let status = child.wait().await.ok();
                    (JobStatus::TimedOut, status.and_then(|s| s.code()))
                }
            }
        };

        if let Some(task) = stdout_task { let _ = task.await; }
        if let Some(task) = stderr_task { let _ = task.await; }
        let message = match outcome {
            JobStatus::Completed => "Completed",
            JobStatus::Cancelled => "Cancelled",
            JobStatus::TimedOut => "Timed out",
            _ => "Failed",
        };
        self.update(id, Some(outcome), None, Some(message.into()), exit_code).await;
        drop(permit);
    }
}
