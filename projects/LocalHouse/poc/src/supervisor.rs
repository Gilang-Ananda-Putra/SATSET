use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(any(target_os = "linux", test))]
use std::path::Path;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{Mutex, Notify, Semaphore, oneshot},
};
use uuid::Uuid;

#[cfg(unix)]
use crate::guardian::ProcessGroupGuardian;
use crate::process_tree::{self, Backend, Escapes};

pub const MAX_PROGRESS_LINE_BYTES: usize = 16 * 1024;
pub const MAX_STDERR_BYTES: usize = 256 * 1024;
pub const DEFAULT_JOB_MEMORY_MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_JOB_CPU_QUOTA: &str = "200000 100000";
pub const DEFAULT_JOB_PIDS_MAX: u32 = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourcePolicy {
    pub max_progress_line_bytes: usize,
    pub max_stderr_bytes: usize,
    pub max_concurrent_jobs: usize,
    pub max_outstanding_jobs: usize,
    pub job_memory_max_bytes: u64,
    pub job_cpu_quota: String,
    pub job_pids_max: u32,
    /// macOS RLIMIT_CPU soft CPU-time limit in seconds.
    pub macos_cpu_time_soft_limit_secs: u64,
    /// macOS RLIMIT_CPU hard CPU-time limit in seconds.
    pub macos_cpu_time_hard_limit_secs: u64,
}

impl Default for ResourcePolicy {
    fn default() -> Self {
        Self {
            max_progress_line_bytes: MAX_PROGRESS_LINE_BYTES,
            max_stderr_bytes: MAX_STDERR_BYTES,
            max_concurrent_jobs: 2,
            max_outstanding_jobs: 10,
            job_memory_max_bytes: DEFAULT_JOB_MEMORY_MAX_BYTES,
            job_cpu_quota: DEFAULT_JOB_CPU_QUOTA.to_string(),
            job_pids_max: DEFAULT_JOB_PIDS_MAX,
            macos_cpu_time_soft_limit_secs: 60,
            macos_cpu_time_hard_limit_secs: 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainmentInfo {
    pub backend: String,
    pub escapes: String,
    pub stops_on_owner_crash: bool,
    pub fallback: Option<String>,
    /// Active owner-crash protection layered on top of the selected containment backend.
    #[serde(default)]
    pub owner_crash_guardian: Option<String>,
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
            owner_crash_guardian: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceEnforcementMode {
    #[default]
    BestEffort,
    Strict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceRequirements {
    pub memory: bool,
    pub cpu: bool,
    pub process_count: bool,
}

impl ResourceRequirements {
    pub const fn all() -> Self {
        Self {
            memory: true,
            cpu: true,
            process_count: true,
        }
    }
    pub const fn cpu_only() -> Self {
        Self {
            memory: false,
            cpu: true,
            process_count: false,
        }
    }
    pub const fn none() -> Self {
        Self {
            memory: false,
            cpu: false,
            process_count: false,
        }
    }
    fn is_empty(self) -> bool {
        !self.memory && !self.cpu && !self.process_count
    }
}
impl Default for ResourceRequirements {
    fn default() -> Self {
        Self::all()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceLimitStatus {
    Applied,
    #[default]
    Unavailable,
    Failed,
    NotSupported,
    NotRequested,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceLimitInfo {
    pub backend: String,
    pub applied: bool,
    pub memory_max: Option<String>,
    pub cpu_max: Option<String>,
    pub pids_max: Option<String>,
    #[serde(default)]
    pub memory_status: ResourceLimitStatus,
    #[serde(default)]
    pub cpu_status: ResourceLimitStatus,
    #[serde(default)]
    pub pids_status: ResourceLimitStatus,
    pub detail: String,
    #[serde(default)]
    pub accounting: Option<ResourceAccountingInfo>,
}

/// OS-reported lifetime accounting for a supervised job.
/// Windows currently populates these values from Job Object queries.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceAccountingInfo {
    pub peak_job_memory_bytes: Option<u64>,
    pub active_processes: Option<u32>,
    pub total_processes: Option<u32>,
    pub terminated_processes: Option<u32>,
    pub page_faults: Option<u32>,
    /// CPU time is reported in 100-nanosecond units by Windows.
    pub total_user_time_100ns: Option<u64>,
    pub total_kernel_time_100ns: Option<u64>,
    /// Linux cgroup counter deltas captured between pre-release and post-workload snapshots.
    #[serde(default)]
    pub linux_memory_max_events_delta: Option<u64>,
    #[serde(default)]
    pub linux_memory_oom_events_delta: Option<u64>,
    #[serde(default)]
    pub linux_memory_oom_kill_events_delta: Option<u64>,
    #[serde(default)]
    pub linux_pids_max_events_delta: Option<u64>,
    #[serde(default)]
    pub linux_cpu_usage_usec_delta: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: Uuid,
    pub status: JobStatus,
    pub progress_percent: u8,
    pub message: String,
    pub exit_code: Option<i32>,
    pub containment: Option<ContainmentInfo>,
    pub stderr_excerpt: Option<String>,
    pub resource_limits: Option<ResourceLimitInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    QueueFull,
    InvalidDuration,
    InvalidSteps,
    ShuttingDown,
    NotFound,
    AlreadyFinished,
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SubmitError {}

struct JobControl {
    record: JobRecord,
    cancel: Option<oneshot::Sender<()>>,
}

struct Inner {
    jobs: HashMap<Uuid, JobControl>,
    outstanding: usize,
}

#[derive(Clone)]
pub struct ProcessSupervisor {
    worker: Arc<PathBuf>,
    max_concurrent: Arc<Semaphore>,
    max_outstanding: usize,
    timeout: Duration,
    inner: Arc<Mutex<Inner>>,
    shutting_down: Arc<AtomicBool>,
    changed: Arc<Notify>,
    policy: ResourcePolicy,
    enforcement_mode: ResourceEnforcementMode,
    resource_requirements: ResourceRequirements,
}

enum WaitOutcome {
    Cancelled,
    Finished(std::io::Result<Option<ExitStatus>>),
    #[cfg(unix)]
    GuardianExited(std::io::Result<ExitStatus>),
}

fn missing_required_limits(
    requirements: ResourceRequirements,
    limits: &ResourceLimitInfo,
) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if requirements.is_empty() {
        missing.push("at least one resource requirement (none configured)");
        return missing;
    }
    if requirements.memory && limits.memory_status != ResourceLimitStatus::Applied {
        missing.push("memory");
    }
    if requirements.cpu && limits.cpu_status != ResourceLimitStatus::Applied {
        missing.push("cpu");
    }
    if requirements.process_count && limits.pids_status != ResourceLimitStatus::Applied {
        missing.push("process_count");
    }
    missing
}

fn worker_release_allowed(
    mode: ResourceEnforcementMode,
    requirements: ResourceRequirements,
    limits: &ResourceLimitInfo,
) -> bool {
    mode == ResourceEnforcementMode::BestEffort
        || missing_required_limits(requirements, limits).is_empty()
}

impl ProcessSupervisor {
    pub fn new(
        worker: PathBuf,
        max_concurrent: usize,
        max_queued: usize,
        timeout: Duration,
    ) -> Self {
        let concurrency = max_concurrent.max(1);
        Self {
            worker: Arc::new(worker),
            max_concurrent: Arc::new(Semaphore::new(concurrency)),
            max_outstanding: concurrency.saturating_add(max_queued),
            timeout,
            inner: Arc::new(Mutex::new(Inner {
                jobs: HashMap::new(),
                outstanding: 0,
            })),
            shutting_down: Arc::new(AtomicBool::new(false)),
            changed: Arc::new(Notify::new()),
            policy: ResourcePolicy {
                max_concurrent_jobs: concurrency,
                max_outstanding_jobs: concurrency.saturating_add(max_queued),
                ..ResourcePolicy::default()
            },
            enforcement_mode: ResourceEnforcementMode::BestEffort,
            resource_requirements: ResourceRequirements::default(),
        }
    }

    pub async fn submit_demo(&self, duration_ms: u64, steps: u8) -> Result<JobRecord, SubmitError> {
        if duration_ms < 100 {
            return Err(SubmitError::InvalidDuration);
        }
        if steps == 0 {
            return Err(SubmitError::InvalidSteps);
        }

        self.submit_args(vec![
            "--duration-ms".into(),
            duration_ms.to_string(),
            "--steps".into(),
            steps.to_string(),
        ])
        .await
    }

    /// POC-only resource probe that writes oversized stdout and stderr streams.
    pub async fn submit_output_flood(
        &self,
        stdout_bytes: usize,
        stderr_bytes: usize,
    ) -> Result<JobRecord, SubmitError> {
        if stdout_bytes == 0 && stderr_bytes == 0 {
            return Err(SubmitError::InvalidDuration);
        }
        self.submit_args(vec![
            "--flood-stdout-bytes".into(),
            stdout_bytes.to_string(),
            "--flood-stderr-bytes".into(),
            stderr_bytes.to_string(),
            "--duration-ms".into(),
            "100".into(),
            "--steps".into(),
            "1".into(),
        ])
        .await
    }

    /// POC-only macOS RLIMIT_CPU probe. The worker reports SIGXCPU when the OS
    /// delivers the soft CPU-time limit signal and exits before the hard limit.
    pub async fn submit_rlimit_cpu_probe(
        &self,
        cpu_burn_ms: u64,
    ) -> Result<JobRecord, SubmitError> {
        if cpu_burn_ms == 0 || cpu_burn_ms > 10_000 {
            return Err(SubmitError::InvalidDuration);
        }
        self.submit_args(vec![
            "--cpu-burn-ms".into(),
            cpu_burn_ms.to_string(),
            "--observe-cpu-limit-signal".into(),
            "--duration-ms".into(),
            "100".into(),
            "--steps".into(),
            "1".into(),
        ])
        .await
    }

    /// POC-only bounded resource stress probe. Callers must opt in explicitly.
    pub async fn submit_resource_probe(
        &self,
        memory_mib: usize,
        cpu_burn_ms: u64,
        child_probe_count: usize,
    ) -> Result<JobRecord, SubmitError> {
        if memory_mib > 4096
            || cpu_burn_ms > 10_000
            || child_probe_count > 256
            || (memory_mib == 0 && cpu_burn_ms == 0 && child_probe_count == 0)
        {
            return Err(SubmitError::InvalidDuration);
        }
        self.submit_args(vec![
            "--memory-mib".into(),
            memory_mib.to_string(),
            "--cpu-burn-ms".into(),
            cpu_burn_ms.to_string(),
            "--child-probe-count".into(),
            child_probe_count.to_string(),
            "--duration-ms".into(),
            "100".into(),
            "--steps".into(),
            "1".into(),
        ])
        .await
    }

    pub async fn submit_tree_probe(
        &self,
        marker_path: PathBuf,
        parent_duration_ms: u64,
        grandchild_delay_ms: u64,
    ) -> Result<JobRecord, SubmitError> {
        if parent_duration_ms < 100 {
            return Err(SubmitError::InvalidDuration);
        }

        self.submit_args(vec![
            "--spawn-grandchild-marker".into(),
            marker_path.to_string_lossy().into_owned(),
            "--parent-duration-ms".into(),
            parent_duration_ms.to_string(),
            "--grandchild-delay-ms".into(),
            grandchild_delay_ms.to_string(),
        ])
        .await
    }

    async fn submit_args(&self, args: Vec<String>) -> Result<JobRecord, SubmitError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(SubmitError::ShuttingDown);
        }

        let id = Uuid::new_v4();
        let (cancel_tx, cancel_rx) = oneshot::channel();

        {
            let mut inner = self.inner.lock().await;
            if self.shutting_down.load(Ordering::Acquire) {
                return Err(SubmitError::ShuttingDown);
            }
            if inner.outstanding >= self.max_outstanding {
                return Err(SubmitError::QueueFull);
            }

            inner.outstanding += 1;
            inner.jobs.insert(
                id,
                JobControl {
                    record: JobRecord {
                        id,
                        status: JobStatus::Queued,
                        progress_percent: 0,
                        message: "Queued".into(),
                        exit_code: None,
                        containment: None,
                        stderr_excerpt: None,
                        resource_limits: None,
                    },
                    cancel: Some(cancel_tx),
                },
            );
        }

        let this = self.clone();
        tokio::spawn(async move {
            this.run_job(id, args, cancel_rx).await;
        });

        self.get(id).await.ok_or(SubmitError::NotFound)
    }

    /// Stop accepting new work, cancel active jobs, and await process-tree cleanup.
    pub async fn shutdown(&self, drain_timeout: Duration) -> Result<(), SubmitError> {
        // This deadline bounds the caller's drain wait, not the lifetime of job cleanup.
        // Cancellation is dispatched first; each run_job retains its ProcessTree and
        // continues close() even if this caller returns ShuttingDown.
        self.shutting_down.store(true, Ordering::Release);
        {
            let mut inner = self.inner.lock().await;
            for job in inner.jobs.values_mut() {
                if !job.record.status.is_terminal()
                    && let Some(cancel) = job.cancel.take()
                {
                    let _ = cancel.send(());
                }
            }
        }
        let drain = async {
            loop {
                if self.inner.lock().await.outstanding == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(drain_timeout, drain)
            .await
            .map_err(|_| SubmitError::ShuttingDown)
    }

    pub fn resource_policy(&self) -> ResourcePolicy {
        self.policy.clone()
    }

    /// Configure the macOS RLIMIT_CPU CPU-time budget.
    /// The soft limit must be non-zero and the hard limit must not be lower.
    pub fn with_macos_cpu_time_limits(
        mut self,
        soft_limit_secs: u64,
        hard_limit_secs: u64,
    ) -> Result<Self, &'static str> {
        if soft_limit_secs == 0 || hard_limit_secs < soft_limit_secs || hard_limit_secs > 86_400 {
            return Err("RLIMIT_CPU requires 1 <= soft <= hard <= 86400 seconds");
        }
        self.policy.macos_cpu_time_soft_limit_secs = soft_limit_secs;
        self.policy.macos_cpu_time_hard_limit_secs = hard_limit_secs;
        Ok(self)
    }

    /// BestEffort preserves historical behavior; Strict fails closed before worker release.
    pub fn with_resource_enforcement(
        mut self,
        mode: ResourceEnforcementMode,
        requirements: ResourceRequirements,
    ) -> Self {
        self.enforcement_mode = mode;
        self.resource_requirements = requirements;
        self
    }

    pub fn resource_enforcement(&self) -> (ResourceEnforcementMode, ResourceRequirements) {
        (self.enforcement_mode, self.resource_requirements)
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub async fn outstanding_jobs(&self) -> usize {
        self.inner.lock().await.outstanding
    }

    pub async fn get(&self, id: Uuid) -> Option<JobRecord> {
        self.inner
            .lock()
            .await
            .jobs
            .get(&id)
            .map(|job| job.record.clone())
    }

    pub async fn cancel(&self, id: Uuid) -> Result<(), SubmitError> {
        let sender = {
            let mut inner = self.inner.lock().await;
            let job = inner.jobs.get_mut(&id).ok_or(SubmitError::NotFound)?;
            if job.record.status.is_terminal() {
                return Err(SubmitError::AlreadyFinished);
            }
            job.cancel.take()
        };

        if let Some(sender) = sender {
            let _ = sender.send(());
        }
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
            if let Some(value) = progress {
                job.record.progress_percent = value.min(100);
            }
            if let Some(value) = message {
                job.record.message = value;
            }
            if let Some(value) = exit_code {
                job.record.exit_code = Some(value);
            }
            if let Some(value) = containment {
                job.record.containment = Some(value);
            }
        }

        if became_terminal {
            inner.outstanding = inner.outstanding.saturating_sub(1);
            self.changed.notify_waiters();
        }
    }

    async fn run_job(&self, id: Uuid, args: Vec<String>, mut cancel_rx: oneshot::Receiver<()>) {
        let permit = tokio::select! {
            _ = &mut cancel_rx => {
                self.update(
                    id,
                    Some(JobStatus::Cancelled),
                    None,
                    Some("Cancelled while queued".into()),
                    None,
                    None,
                ).await;
                return;
            }
            result = self.max_concurrent.clone().acquire_owned() => match result {
                Ok(permit) => permit,
                Err(_) => {
                    self.update(
                        id,
                        Some(JobStatus::Failed),
                        None,
                        Some("Supervisor is shutting down".into()),
                        None,
                        None,
                    ).await;
                    return;
                }
            }
        };

        self.update(
            id,
            Some(JobStatus::Running),
            None,
            Some("Worker starting".into()),
            None,
            None,
        )
        .await;

        let mut command = Command::new(self.worker.as_ref());
        command
            .args(&args)
            .arg("--wait-for-release")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::CommandExt;
            // RLIMIT_CPU is inherited by descendants and is installed in the
            // forked child before exec, so the worker cannot run outside it.
            let soft_limit_secs = self.policy.macos_cpu_time_soft_limit_secs;
            let hard_limit_secs = self.policy.macos_cpu_time_hard_limit_secs;
            unsafe {
                command.as_std_mut().pre_exec(move || {
                    let limit = libc::rlimit {
                        rlim_cur: soft_limit_secs as libc::rlim_t,
                        rlim_max: hard_limit_secs as libc::rlim_t,
                    };
                    if libc::setrlimit(libc::RLIMIT_CPU, &limit) == 0 {
                        Ok(())
                    } else {
                        Err(std::io::Error::last_os_error())
                    }
                });
            }
        }

        let (mut child, mut tree) = match process_tree::spawn(&mut command) {
            Ok(pair) => pair,
            Err(error) => {
                self.update(
                    id,
                    Some(JobStatus::Failed),
                    None,
                    Some(format!("Failed to establish process containment: {error}")),
                    None,
                    None,
                )
                .await;
                drop(permit);
                return;
            }
        };

        let containment = ContainmentInfo::from(tree.containment());
        #[cfg(unix)]
        let mut containment = containment;
        #[cfg(windows)]
        let (mut resource_limits, windows_job_guard) =
            apply_windows_job_limits(&child, &self.policy);
        #[cfg(target_os = "linux")]
        let mut resource_limits = apply_resource_limits(&tree, self.policy.clone()).await;
        #[cfg(all(not(windows), not(target_os = "linux")))]
        let resource_limits = apply_resource_limits(&tree, self.policy.clone()).await;
        #[cfg(target_os = "linux")]
        let linux_cgroup_path = tree.cgroup_path().map(Path::to_path_buf);
        #[cfg(target_os = "linux")]
        let linux_cgroup_baseline = if let Some(path) = linux_cgroup_path.as_ref() {
            Some(read_cgroup_counters(path).await)
        } else {
            None
        };

        // Persist native capability results before optional recovery setup.
        // If guardian creation fails, the failed job must still report the
        // resource controls that were actually applied or unavailable.
        if let Some(job) = self.inner.lock().await.jobs.get_mut(&id) {
            job.record.resource_limits = Some(resource_limits.clone());
        }

        // On Unix process-group backends, start a lease-bound guardian while the
        // worker is still waiting for its release byte. Its live group membership
        // anchors the PGID; lease EOF kills the group, including the guardian.
        #[cfg(unix)]
        let mut process_group_guardian = if containment.backend == "unix_process_group" {
            match child.id() {
                Some(worker_pid) => match ProcessGroupGuardian::spawn(worker_pid, id).await {
                    Ok(guardian) => {
                        containment.stops_on_owner_crash = true;
                        containment.owner_crash_guardian =
                            Some("unix_process_group_lease_v1".into());
                        Some(guardian)
                    }
                    Err(error) => {
                        drop(child.stdin.take());
                        let cleanup = tree.close(&mut child).await;
                        let message = match cleanup {
                            Ok(()) => format!(
                                "Process-group guardian setup failed; worker remained gated: {error}"
                            ),
                            Err(cleanup_error) => format!(
                                "Process-group guardian setup failed; worker remained gated: {error}; process-tree cleanup failed: {cleanup_error}"
                            ),
                        };
                        self.update(
                            id,
                            Some(JobStatus::Failed),
                            None,
                            Some(message),
                            None,
                            Some(containment),
                        )
                        .await;
                        drop(permit);
                        return;
                    }
                },
                None => {
                    drop(child.stdin.take());
                    let cleanup = tree.close(&mut child).await;
                    let message = match cleanup {
                        Ok(()) => {
                            "Worker PID unavailable; process-group guardian could not be registered"
                                .into()
                        }
                        Err(error) => format!(
                            "Worker PID unavailable; guardian registration failed and tree cleanup failed: {error}"
                        ),
                    };
                    self.update(
                        id,
                        Some(JobStatus::Failed),
                        None,
                        Some(message),
                        None,
                        Some(containment),
                    )
                    .await;
                    drop(permit);
                    return;
                }
            }
        } else {
            None
        };
        self.update(
            id,
            None,
            None,
            Some(format!("Worker prepared using {}", containment.backend)),
            None,
            Some(containment.clone()),
        )
        .await;
        let missing = missing_required_limits(self.resource_requirements, &resource_limits);
        if !worker_release_allowed(
            self.enforcement_mode,
            self.resource_requirements,
            &resource_limits,
        ) {
            // Close the release channel first. Even if process-tree cleanup reports
            // an error, the waiting fixture sees EOF and cannot start its workload.
            drop(child.stdin.take());
            let cleanup = tree.close(&mut child).await;
            #[cfg(unix)]
            if let Some(guardian) = process_group_guardian.as_mut() {
                guardian.close_lease();
                let _ = tokio::time::timeout(Duration::from_secs(2), guardian.wait()).await;
            }
            let message = match cleanup {
                Ok(()) => format!(
                    "Strict resource enforcement rejected worker; required limits not active: {}",
                    missing.join(", ")
                ),
                Err(error) => format!(
                    "Strict resource enforcement rejected worker; required limits not active: {}; process-tree cleanup failed: {error}",
                    missing.join(", ")
                ),
            };
            self.update(
                id,
                Some(JobStatus::Failed),
                None,
                Some(message),
                None,
                Some(containment),
            )
            .await;
            drop(permit);
            return;
        }

        // Strict mode reaches this release point only after every explicitly required
        // resource capability has been confirmed as active for this worker.
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(error) = stdin.write_all(b"R").await {
                tracing::warn!(%error, %id, "failed to release worker after resource setup");
                let _ = tree.close(&mut child).await;
                #[cfg(unix)]
                if let Some(guardian) = process_group_guardian.as_mut() {
                    guardian.close_lease();
                    let _ = tokio::time::timeout(Duration::from_secs(2), guardian.wait()).await;
                }
                self.update(
                    id,
                    Some(JobStatus::Failed),
                    None,
                    Some(format!(
                        "Worker release failed after resource setup: {error}"
                    )),
                    None,
                    Some(containment),
                )
                .await;
                drop(permit);
                return;
            }
            let _ = stdin.shutdown().await;
        } else {
            let _ = tree.kill();
            #[cfg(unix)]
            if let Some(guardian) = process_group_guardian.as_mut() {
                guardian.close_lease();
                let _ = tokio::time::timeout(Duration::from_secs(2), guardian.wait()).await;
            }
            self.update(
                id,
                Some(JobStatus::Failed),
                None,
                Some("Worker release channel was unavailable".into()),
                None,
                Some(containment),
            )
            .await;
            drop(permit);
            return;
        }

        let stdout_limit = self.policy.max_progress_line_bytes;
        let stdout_task = child.stdout.take().map(|stdout| {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut buffer = [0_u8; 4096];
                let mut line = Vec::with_capacity(256);
                let mut discarding = false;

                loop {
                    let read = match reader.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };

                    for &byte in &buffer[..read] {
                        if !discarding {
                            if line.len() >= stdout_limit {
                                line.clear();
                                discarding = true;
                            } else {
                                line.push(byte);
                            }
                        }

                        if byte == b'\n' {
                            if !discarding
                                && let Ok(value) =
                                    serde_json::from_slice::<serde_json::Value>(&line)
                            {
                                let mut state = inner.lock().await;
                                if let Some(job) = state.jobs.get_mut(&id) {
                                    if let Some(progress) =
                                        value.get("progress_percent").and_then(|v| v.as_u64())
                                    {
                                        job.record.progress_percent = progress.min(100) as u8;
                                    }
                                    if let Some(message) =
                                        value.get("message").and_then(|v| v.as_str())
                                    {
                                        job.record.message = message.to_owned();
                                    }
                                    if let Some(signal) =
                                        value.get("rlimit_cpu_signal").and_then(|v| v.as_str())
                                        && let Some(limits) = job.record.resource_limits.as_mut()
                                    {
                                        limits.detail.push_str(&format!(
                                            "; worker observed OS RLIMIT_CPU signal: {signal}"
                                        ));
                                    }
                                }
                            }
                            line.clear();
                            discarding = false;
                        }
                    }
                }
            })
        });

        let stderr_limit = self.policy.max_stderr_bytes;
        let stderr_task = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buffer = [0_u8; 4096];
                let mut excerpt = Vec::with_capacity(stderr_limit.min(4096));
                loop {
                    match reader.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            let remaining = stderr_limit.saturating_sub(excerpt.len());
                            let keep = remaining.min(read);
                            excerpt.extend_from_slice(&buffer[..keep]);
                            // Always drain the pipe, but retain only the bounded prefix.
                        }
                    }
                }
                let mut text = String::from_utf8_lossy(&excerpt).into_owned();
                let mut end = text.len().min(stderr_limit);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text
            })
        });

        #[cfg(unix)]
        let wait_outcome = if let Some(guardian) = process_group_guardian.as_mut() {
            tokio::select! {
                _ = &mut cancel_rx => WaitOutcome::Cancelled,
                result = tree.wait_timeout(&mut child, self.timeout) => {
                    WaitOutcome::Finished(result)
                }
                result = guardian.wait() => WaitOutcome::GuardianExited(result),
            }
        } else {
            tokio::select! {
                _ = &mut cancel_rx => WaitOutcome::Cancelled,
                result = tree.wait_timeout(&mut child, self.timeout) => {
                    WaitOutcome::Finished(result)
                }
            }
        };
        #[cfg(not(unix))]
        let wait_outcome = tokio::select! {
            _ = &mut cancel_rx => WaitOutcome::Cancelled,
            result = tree.wait_timeout(&mut child, self.timeout) => {
                WaitOutcome::Finished(result)
            }
        };

        // Compare Linux cgroup counters against the pre-release baseline before cleanup removes the cgroup.
        #[cfg(target_os = "linux")]
        if let (Some(path), Some(baseline)) =
            (linux_cgroup_path.as_ref(), linux_cgroup_baseline.as_ref())
        {
            let after = read_cgroup_counters(path).await;
            let accounting = resource_limits
                .accounting
                .get_or_insert_with(ResourceAccountingInfo::default);
            accounting.linux_memory_max_events_delta =
                cgroup_counter_delta(after.memory_max_events, baseline.memory_max_events);
            accounting.linux_memory_oom_events_delta =
                cgroup_counter_delta(after.memory_oom_events, baseline.memory_oom_events);
            accounting.linux_memory_oom_kill_events_delta = cgroup_counter_delta(
                after.memory_oom_kill_events,
                baseline.memory_oom_kill_events,
            );
            accounting.linux_pids_max_events_delta =
                cgroup_counter_delta(after.pids_max_events, baseline.pids_max_events);
            accounting.linux_cpu_usage_usec_delta =
                cgroup_counter_delta(after.cpu_usage_usec, baseline.cpu_usage_usec);

            resource_limits.detail.push_str(&format!(
                "; Linux cgroup counter deltas: memory.max={}, memory.oom={}, memory.oom_kill={}, pids.max={}, cpu.usage_usec={}",
                display_counter(accounting.linux_memory_max_events_delta),
                display_counter(accounting.linux_memory_oom_events_delta),
                display_counter(accounting.linux_memory_oom_kill_events_delta),
                display_counter(accounting.linux_pids_max_events_delta),
                display_counter(accounting.linux_cpu_usage_usec_delta),
            ));
            if let Some(job) = self.inner.lock().await.jobs.get_mut(&id) {
                job.record.resource_limits = Some(resource_limits.clone());
            }
        }

        // Query Windows accounting while the supervisor-owned Job Object handle
        // is still alive. Process-tree cleanup can close its own containment
        // handle and remove remaining descendants.
        #[cfg(windows)]
        if let Some(job_handle) = windows_job_guard.as_ref() {
            let (accounting, detail) = read_windows_job_accounting(job_handle);
            resource_limits.accounting = accounting;
            resource_limits.detail.push_str("; ");
            resource_limits.detail.push_str(&detail);
            if let Some(job) = self.inner.lock().await.jobs.get_mut(&id) {
                job.record.resource_limits = Some(resource_limits.clone());
            }
        }

        // The tree remains owned by this task across select cancellation.
        // Closing it kills any descendants even if the root exited normally.
        // child-tree 0.2.7 closes by killing every process held by the tree first,
        // then waiting for the tree to drain. Keep this cleanup in the job task even
        // when the outer supervisor shutdown deadline has already expired.
        let cleanup_result = tree.close(&mut child).await;

        #[cfg(unix)]
        let guardian_exit_observed = matches!(&wait_outcome, WaitOutcome::GuardianExited(_));
        #[cfg(unix)]
        if let Some(guardian) = process_group_guardian.as_mut() {
            // If tree.close timed out, EOF asks the still-live guardian to force
            // the exact anchored group down. On successful close it is already dead.
            guardian.close_lease();
            if !guardian_exit_observed {
                let _ = tokio::time::timeout(Duration::from_secs(2), guardian.wait()).await;
            }
        }

        let (outcome, exit_code, message) = match (wait_outcome, cleanup_result) {
            (WaitOutcome::Cancelled, Ok(())) => {
                let code = child
                    .try_wait()
                    .ok()
                    .flatten()
                    .and_then(|status| status.code());
                (
                    JobStatus::Cancelled,
                    code,
                    "Cancelled; process tree closed".into(),
                )
            }
            (WaitOutcome::Cancelled, Err(error)) => (
                JobStatus::Failed,
                None,
                format!("Cancellation requested but process-tree cleanup failed: {error}"),
            ),
            (WaitOutcome::Finished(Ok(Some(status))), Ok(())) if status.success() => (
                JobStatus::Completed,
                status.code(),
                "Completed; process tree closed".into(),
            ),
            (WaitOutcome::Finished(Ok(Some(status))), Ok(())) => (
                JobStatus::Failed,
                status.code(),
                format!("Worker exited unsuccessfully: {status}"),
            ),
            (WaitOutcome::Finished(Ok(None)), Ok(())) => (
                JobStatus::TimedOut,
                None,
                "Timed out; process tree closed".into(),
            ),
            (WaitOutcome::Finished(Err(error)), _) => (
                JobStatus::Failed,
                None,
                format!("Process-tree wait failed: {error}"),
            ),
            (WaitOutcome::Finished(Ok(_)), Err(error)) => (
                JobStatus::Failed,
                None,
                format!("Process-tree cleanup failed: {error}"),
            ),
            #[cfg(unix)]
            (WaitOutcome::GuardianExited(Ok(status)), Ok(())) => (
                JobStatus::Failed,
                status.code(),
                format!("Process-group guardian exited before the worker tree settled: {status}"),
            ),
            #[cfg(unix)]
            (WaitOutcome::GuardianExited(Err(error)), _) => (
                JobStatus::Failed,
                None,
                format!("Process-group guardian wait failed: {error}"),
            ),
            #[cfg(unix)]
            (WaitOutcome::GuardianExited(Ok(status)), Err(error)) => (
                JobStatus::Failed,
                status.code(),
                format!(
                    "Process-group guardian exited ({status}) and tree cleanup failed: {error}"
                ),
            ),
        };

        if let Some(task) = stdout_task {
            let _ = task.await;
        }
        let stderr_excerpt = if let Some(task) = stderr_task {
            task.await.ok()
        } else {
            None
        };

        if let Some(excerpt) = stderr_excerpt
            && let Some(job) = self.inner.lock().await.jobs.get_mut(&id)
        {
            job.record.stderr_excerpt = Some(excerpt);
        }

        self.update(
            id,
            Some(outcome),
            None,
            Some(message),
            exit_code,
            Some(containment),
        )
        .await;

        drop(permit);
    }
}

#[cfg(any(target_os = "linux", test))]
async fn write_cgroup_controls(path: &Path, policy: &ResourcePolicy) -> ResourceLimitInfo {
    let memory = policy.job_memory_max_bytes.to_string();
    let cpu = policy.job_cpu_quota.clone();
    let pids = policy.job_pids_max.to_string();
    let memory_result = tokio::fs::write(path.join("memory.max"), memory.as_bytes()).await;
    let cpu_result = tokio::fs::write(path.join("cpu.max"), cpu.as_bytes()).await;
    let pids_result = tokio::fs::write(path.join("pids.max"), pids.as_bytes()).await;

    let memory_status = if memory_result.is_ok() {
        ResourceLimitStatus::Applied
    } else {
        ResourceLimitStatus::Failed
    };
    let cpu_status = if cpu_result.is_ok() {
        ResourceLimitStatus::Applied
    } else {
        ResourceLimitStatus::Failed
    };
    let pids_status = if pids_result.is_ok() {
        ResourceLimitStatus::Applied
    } else {
        ResourceLimitStatus::Failed
    };
    let applied = memory_status == ResourceLimitStatus::Applied
        && cpu_status == ResourceLimitStatus::Applied
        && pids_status == ResourceLimitStatus::Applied;

    let mut applied_names = Vec::new();
    let mut failed_names = Vec::new();
    for (name, status) in [
        ("memory.max", memory_status),
        ("cpu.max", cpu_status),
        ("pids.max", pids_status),
    ] {
        if status == ResourceLimitStatus::Applied {
            applied_names.push(name);
        } else {
            failed_names.push(name);
        }
    }
    ResourceLimitInfo {
        backend: "linux_cgroup_v2".into(),
        applied,
        memory_max: (memory_status == ResourceLimitStatus::Applied).then_some(memory),
        cpu_max: (cpu_status == ResourceLimitStatus::Applied).then_some(cpu),
        pids_max: (pids_status == ResourceLimitStatus::Applied).then_some(pids),
        memory_status,
        cpu_status,
        pids_status,
        detail: if applied {
            format!("Applied cgroup controls: {}", applied_names.join(", "))
        } else {
            format!(
                "Partial cgroup controls. Applied: {}; failed/unavailable: {}",
                applied_names.join(", "),
                failed_names.join(", ")
            )
        },
        accounting: None,
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, Default)]
struct LinuxCgroupCounters {
    memory_max_events: Option<u64>,
    memory_oom_events: Option<u64>,
    memory_oom_kill_events: Option<u64>,
    pids_max_events: Option<u64>,
    cpu_usage_usec: Option<u64>,
}

#[cfg(target_os = "linux")]
fn parse_cgroup_counter(contents: &str, key: &str) -> Option<u64> {
    contents.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let name = fields.next()?;
        let value = fields.next()?;
        (name == key).then(|| value.parse::<u64>().ok()).flatten()
    })
}

#[cfg(target_os = "linux")]
fn cgroup_counter_delta(after: Option<u64>, before: Option<u64>) -> Option<u64> {
    after
        .zip(before)
        .and_then(|(after, before)| after.checked_sub(before))
}

#[cfg(target_os = "linux")]
fn display_counter(value: Option<u64>) -> String {
    value.map_or_else(|| "unavailable".into(), |value| value.to_string())
}

#[cfg(target_os = "linux")]
async fn read_cgroup_counters(path: &Path) -> LinuxCgroupCounters {
    let memory_events = tokio::fs::read_to_string(path.join("memory.events"))
        .await
        .ok();
    let pids_events = tokio::fs::read_to_string(path.join("pids.events"))
        .await
        .ok();
    let cpu_stat = tokio::fs::read_to_string(path.join("cpu.stat")).await.ok();

    LinuxCgroupCounters {
        memory_max_events: memory_events
            .as_deref()
            .and_then(|value| parse_cgroup_counter(value, "max")),
        memory_oom_events: memory_events
            .as_deref()
            .and_then(|value| parse_cgroup_counter(value, "oom")),
        memory_oom_kill_events: memory_events
            .as_deref()
            .and_then(|value| parse_cgroup_counter(value, "oom_kill")),
        pids_max_events: pids_events
            .as_deref()
            .and_then(|value| parse_cgroup_counter(value, "max")),
        cpu_usage_usec: cpu_stat
            .as_deref()
            .and_then(|value| parse_cgroup_counter(value, "usage_usec")),
    }
}

#[cfg(not(windows))]
async fn apply_resource_limits(
    tree: &process_tree::ProcessTree,
    policy: ResourcePolicy,
) -> ResourceLimitInfo {
    #[cfg(target_os = "linux")]
    {
        let Some(path) = tree.cgroup_path().map(Path::to_path_buf) else {
            return ResourceLimitInfo {
                backend: "process_group_fallback".into(),
                applied: false,
                memory_max: None,
                cpu_max: None,
                pids_max: None,
                memory_status: ResourceLimitStatus::Unavailable,
                cpu_status: ResourceLimitStatus::Unavailable,
                pids_status: ResourceLimitStatus::Unavailable,
                detail: "No delegated cgroup v2 is available; OS hard limits were not applied"
                    .into(),
                accounting: None,
            };
        };
        write_cgroup_controls(&path, &policy).await
    }
    #[cfg(target_os = "macos")]
    {
        let _ = tree;
        ResourceLimitInfo {
            backend: "macos_rlimit_cpu_time".into(),
            applied: true,
            memory_max: None,
            cpu_max: Some(format!(
                "{}s_soft/{}s_hard_cpu_time_budget",
                policy.macos_cpu_time_soft_limit_secs, policy.macos_cpu_time_hard_limit_secs
            )),
            pids_max: None,
            memory_status: ResourceLimitStatus::NotSupported,
            cpu_status: ResourceLimitStatus::Applied,
            pids_status: ResourceLimitStatus::NotSupported,
            detail: format!(
                "RLIMIT_CPU configured before exec and inherited by descendants: soft={}s, hard={}s CPU time; macOS backend has no aggregate memory or process-count quota",
                policy.macos_cpu_time_soft_limit_secs, policy.macos_cpu_time_hard_limit_secs
            ),
            accounting: None,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (tree, policy);
        ResourceLimitInfo {
            backend: "unsupported_on_this_poc_platform".into(),
            applied: false,
            memory_max: None,
            cpu_max: None,
            pids_max: None,
            memory_status: ResourceLimitStatus::NotSupported,
            cpu_status: ResourceLimitStatus::NotSupported,
            pids_status: ResourceLimitStatus::NotSupported,
            detail: "Hard per-job CPU/RAM/process quotas are not implemented for this platform"
                .into(),
            accounting: None,
        }
    }
}

#[cfg(windows)]
fn read_windows_job_accounting(
    job: &std::os::windows::io::OwnedHandle,
) -> (Option<ResourceAccountingInfo>, String) {
    use std::{mem::size_of, os::windows::io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject,
        },
    };

    let raw_job = job.as_raw_handle() as HANDLE;
    let mut basic = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let basic_ok = unsafe {
        QueryInformationJobObject(
            raw_job,
            JobObjectBasicAccountingInformation,
            (&mut basic as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            std::ptr::null_mut(),
        ) != 0
    };
    let basic_error = (!basic_ok).then(|| std::io::Error::last_os_error().to_string());

    let mut extended = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    let extended_ok = unsafe {
        QueryInformationJobObject(
            raw_job,
            JobObjectExtendedLimitInformation,
            (&mut extended as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        ) != 0
    };
    let extended_error = (!extended_ok).then(|| std::io::Error::last_os_error().to_string());

    let accounting = ResourceAccountingInfo {
        peak_job_memory_bytes: extended_ok.then_some(extended.PeakJobMemoryUsed as u64),
        active_processes: basic_ok.then_some(basic.ActiveProcesses),
        total_processes: basic_ok.then_some(basic.TotalProcesses),
        terminated_processes: basic_ok.then_some(basic.TotalTerminatedProcesses),
        page_faults: basic_ok.then_some(basic.TotalPageFaultCount),
        total_user_time_100ns: basic_ok.then(|| u64::try_from(basic.TotalUserTime).unwrap_or(0)),
        total_kernel_time_100ns: basic_ok
            .then(|| u64::try_from(basic.TotalKernelTime).unwrap_or(0)),
        linux_memory_max_events_delta: None,
        linux_memory_oom_events_delta: None,
        linux_memory_oom_kill_events_delta: None,
        linux_pids_max_events_delta: None,
        linux_cpu_usage_usec_delta: None,
    };
    let any_query_succeeded = basic_ok || extended_ok;

    let detail = format!(
        "Windows Job Object accounting: PeakJobMemoryUsed={} bytes; ActiveProcesses={}; TotalProcesses={}; TotalTerminatedProcesses={}; TotalPageFaultCount={}; TotalUserTime100ns={}; TotalKernelTime100ns={}; basic_query={}; extended_query={}",
        accounting
            .peak_job_memory_bytes
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        accounting
            .active_processes
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        accounting
            .total_processes
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        accounting
            .terminated_processes
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        accounting
            .page_faults
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        accounting
            .total_user_time_100ns
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        accounting
            .total_kernel_time_100ns
            .map_or_else(|| "unavailable".into(), |v| v.to_string()),
        basic_error.map_or_else(|| "ok".into(), |error| format!("failed: {error}")),
        extended_error.map_or_else(|| "ok".into(), |error| format!("failed: {error}")),
    );

    (any_query_succeeded.then_some(accounting), detail)
}

#[cfg(windows)]
fn apply_windows_job_limits(
    child: &tokio::process::Child,
    policy: &ResourcePolicy,
) -> (ResourceLimitInfo, Option<std::os::windows::io::OwnedHandle>) {
    use std::{
        mem::size_of,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
            JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
            JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
    };
    let failed = |detail: String| ResourceLimitInfo {
        backend: "windows_job_object".into(),
        applied: false,
        memory_max: None,
        cpu_max: None,
        pids_max: None,
        memory_status: ResourceLimitStatus::Failed,
        cpu_status: ResourceLimitStatus::Failed,
        pids_status: ResourceLimitStatus::Failed,
        detail,
        accounting: None,
    };
    let unavailable = |detail: String| ResourceLimitInfo {
        backend: "windows_job_object".into(),
        applied: false,
        memory_max: None,
        cpu_max: None,
        pids_max: None,
        memory_status: ResourceLimitStatus::Unavailable,
        cpu_status: ResourceLimitStatus::Unavailable,
        pids_status: ResourceLimitStatus::Unavailable,
        detail,
        accounting: None,
    };
    let raw_job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw_job.is_null() {
        return (
            unavailable(format!(
                "CreateJobObjectW failed: {}",
                std::io::Error::last_os_error()
            )),
            None,
        );
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw_job as _) };
    let extended = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_JOB_MEMORY
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            ActiveProcessLimit: policy.job_pids_max,
            ..Default::default()
        },
        JobMemoryLimit: policy.job_memory_max_bytes.min(usize::MAX as u64) as usize,
        ..Default::default()
    };
    let extended_ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectExtendedLimitInformation,
            (&extended as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
    };
    if !extended_ok {
        return (
            failed(format!(
                "SetInformationJobObject(extended limits) failed: {}",
                std::io::Error::last_os_error()
            )),
            None,
        );
    }
    let cpu = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
        ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 { CpuRate: 5_000 },
    };
    let cpu_ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectCpuRateControlInformation,
            (&cpu as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
            size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
        ) != 0
    };
    if !cpu_ok {
        return (
            failed(format!(
                "CPU hard-cap setup failed: {}",
                std::io::Error::last_os_error()
            )),
            None,
        );
    }
    let Some(process) = child.raw_handle().map(|handle| handle as HANDLE) else {
        return (
            failed("Tokio child process handle was unavailable for Job Object assignment".into()),
            None,
        );
    };
    let assigned = unsafe { AssignProcessToJobObject(job.as_raw_handle() as HANDLE, process) != 0 };
    if !assigned {
        return (
            failed(format!(
                "AssignProcessToJobObject failed (nested jobs may be restricted): {}",
                std::io::Error::last_os_error()
            )),
            None,
        );
    }
    (
        ResourceLimitInfo {
            backend: "windows_job_object".into(),
            applied: true,
            memory_max: Some(policy.job_memory_max_bytes.to_string()),
            cpu_max: Some("hard_cap_50_percent_of_system_cpu".into()),
            pids_max: Some(policy.job_pids_max.to_string()),
            memory_status: ResourceLimitStatus::Applied,
            cpu_status: ResourceLimitStatus::Applied,
            pids_status: ResourceLimitStatus::Applied,
            detail: format!(
                "Windows Job Object limits applied before worker release: {} bytes job commit, 50% CPU hard cap, {} active processes",
                policy.job_memory_max_bytes, policy.job_pids_max
            ),
            accounting: None,
        },
        Some(job),
    )
}

#[cfg(test)]
mod resource_control_tests {
    use super::*;
    use std::{fs, path::PathBuf};

    fn fixture_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("localhouse-{label}-{}", Uuid::new_v4()))
    }

    #[tokio::test]
    async fn cgroup_controls_are_written_when_all_controller_files_exist() {
        let path = fixture_dir("cgroup-complete");
        fs::create_dir_all(&path).unwrap();
        for name in ["memory.max", "cpu.max", "pids.max"] {
            fs::write(path.join(name), b"").unwrap();
        }

        let policy = ResourcePolicy::default();
        let info = write_cgroup_controls(&path, &policy).await;

        assert!(info.applied, "{}", info.detail);
        assert_eq!(
            fs::read_to_string(path.join("memory.max")).unwrap(),
            "1073741824"
        );
        assert_eq!(
            fs::read_to_string(path.join("cpu.max")).unwrap(),
            "200000 100000"
        );
        assert_eq!(fs::read_to_string(path.join("pids.max")).unwrap(), "64");
        let _ = fs::remove_dir_all(path);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_cgroup_counter_parser_reads_keyed_values_and_deltas() {
        let memory_events = ["low 0", "high 1", "max 4", "oom 2", "oom_kill 1"].join("\n");
        let pids_events = ["max 3"].join("\n");
        let cpu_stat = ["usage_usec 9000", "user_usec 8000", "system_usec 1000"].join("\n");

        assert_eq!(parse_cgroup_counter(&memory_events, "max"), Some(4));
        assert_eq!(parse_cgroup_counter(&memory_events, "oom"), Some(2));
        assert_eq!(parse_cgroup_counter(&memory_events, "oom_kill"), Some(1));
        assert_eq!(parse_cgroup_counter(&pids_events, "max"), Some(3));
        assert_eq!(parse_cgroup_counter(&cpu_stat, "usage_usec"), Some(9000));
        assert_eq!(parse_cgroup_counter(&cpu_stat, "missing"), None);
        assert_eq!(cgroup_counter_delta(Some(8), Some(3)), Some(5));
        assert_eq!(cgroup_counter_delta(Some(2), Some(3)), None);
    }

    #[tokio::test]
    async fn cgroup_controls_report_partial_failure_when_controller_is_missing() {
        let path = fixture_dir("cgroup-partial");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("memory.max"), b"").unwrap();
        fs::create_dir(path.join("cpu.max")).unwrap();
        fs::create_dir(path.join("pids.max")).unwrap();

        let info = write_cgroup_controls(&path, &ResourcePolicy::default()).await;

        assert!(!info.applied);
        assert!(info.memory_max.is_some());
        assert!(info.cpu_max.is_none());
        assert!(info.pids_max.is_none());
        assert!(info.detail.contains("cpu.max"));
        assert!(info.detail.contains("pids.max"));
        let _ = fs::remove_dir_all(path);
    }
}

#[cfg(test)]
mod enforcement_policy_tests {
    use super::*;

    fn limits(
        memory: ResourceLimitStatus,
        cpu: ResourceLimitStatus,
        pids: ResourceLimitStatus,
    ) -> ResourceLimitInfo {
        ResourceLimitInfo {
            backend: "test_backend".into(),
            applied: memory == ResourceLimitStatus::Applied
                && cpu == ResourceLimitStatus::Applied
                && pids == ResourceLimitStatus::Applied,
            memory_max: None,
            cpu_max: None,
            pids_max: None,
            memory_status: memory,
            cpu_status: cpu,
            pids_status: pids,
            detail: "synthetic capability report".into(),
            accounting: None,
        }
    }

    #[test]
    fn best_effort_preserves_worker_release_when_limits_are_unavailable() {
        let report = limits(
            ResourceLimitStatus::Unavailable,
            ResourceLimitStatus::Failed,
            ResourceLimitStatus::NotSupported,
        );
        assert!(worker_release_allowed(
            ResourceEnforcementMode::BestEffort,
            ResourceRequirements::all(),
            &report,
        ));
    }

    #[test]
    fn strict_rejects_each_missing_required_resource_independently() {
        let unavailable = limits(
            ResourceLimitStatus::NotSupported,
            ResourceLimitStatus::Unavailable,
            ResourceLimitStatus::Failed,
        );

        assert_eq!(
            missing_required_limits(
                ResourceRequirements {
                    memory: true,
                    cpu: false,
                    process_count: false
                },
                &unavailable,
            ),
            vec!["memory"],
        );
        assert_eq!(
            missing_required_limits(
                ResourceRequirements {
                    memory: false,
                    cpu: true,
                    process_count: false
                },
                &unavailable,
            ),
            vec!["cpu"],
        );
        assert_eq!(
            missing_required_limits(
                ResourceRequirements {
                    memory: false,
                    cpu: false,
                    process_count: true
                },
                &unavailable,
            ),
            vec!["process_count"],
        );
    }

    #[test]
    fn strict_rejects_partial_capability_application() {
        let report = limits(
            ResourceLimitStatus::Applied,
            ResourceLimitStatus::Applied,
            ResourceLimitStatus::Failed,
        );
        assert!(!worker_release_allowed(
            ResourceEnforcementMode::Strict,
            ResourceRequirements::all(),
            &report,
        ));
        assert_eq!(
            missing_required_limits(ResourceRequirements::all(), &report),
            vec!["process_count"],
        );
    }

    #[test]
    fn strict_accepts_only_the_resources_explicitly_required_and_applied() {
        let report = limits(
            ResourceLimitStatus::NotSupported,
            ResourceLimitStatus::Applied,
            ResourceLimitStatus::NotSupported,
        );
        assert!(worker_release_allowed(
            ResourceEnforcementMode::Strict,
            ResourceRequirements::cpu_only(),
            &report,
        ));
    }

    #[test]
    fn strict_rejects_an_empty_requirement_set() {
        let report = limits(
            ResourceLimitStatus::Applied,
            ResourceLimitStatus::Applied,
            ResourceLimitStatus::Applied,
        );
        assert!(!worker_release_allowed(
            ResourceEnforcementMode::Strict,
            ResourceRequirements::none(),
            &report,
        ));
    }
}

#[cfg(test)]
mod resource_limit_compatibility_tests {
    use super::*;

    #[test]
    fn legacy_resource_limit_report_deserializes_with_unavailable_status_defaults() {
        let legacy = r#"{
            "backend": "legacy_backend",
            "applied": false,
            "memory_max": null,
            "cpu_max": null,
            "pids_max": null,
            "detail": "legacy report without per-resource statuses"
        }"#;

        let report: ResourceLimitInfo = serde_json::from_str(legacy).unwrap();
        assert_eq!(report.memory_status, ResourceLimitStatus::Unavailable);
        assert_eq!(report.cpu_status, ResourceLimitStatus::Unavailable);
        assert_eq!(report.pids_status, ResourceLimitStatus::Unavailable);
        assert!(report.accounting.is_none());
    }

    #[test]
    fn legacy_resource_policy_deserializes_with_default_macos_cpu_budget() {
        let legacy = r#"{
            "max_progress_line_bytes": 16384,
            "max_stderr_bytes": 262144,
            "max_concurrent_jobs": 2,
            "max_outstanding_jobs": 10,
            "job_memory_max_bytes": 1073741824,
            "job_cpu_quota": "200000 100000",
            "job_pids_max": 64
        }"#;

        let policy: ResourcePolicy = serde_json::from_str(legacy).unwrap();
        assert_eq!(policy.macos_cpu_time_soft_limit_secs, 60);
        assert_eq!(policy.macos_cpu_time_hard_limit_secs, 60);
    }

    #[test]
    fn default_enforcement_configuration_remains_best_effort() {
        assert_eq!(
            ResourceEnforcementMode::default(),
            ResourceEnforcementMode::BestEffort
        );
        assert_eq!(ResourceRequirements::default(), ResourceRequirements::all());
    }
}
