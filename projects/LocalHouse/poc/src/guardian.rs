//! Lease-bound process-group guardian for Unix process-group fallback trees.
//!
//! The guardian joins the already-created worker process group before the worker
//! is released. Its live membership anchors the PGID against reuse. If the
//! supervisor lease closes, the guardian SIGKILLs the entire group, including
//! itself. This does not contain descendants that deliberately leave the group.

#[cfg(unix)]
mod unix {
    use std::{io, path::PathBuf, process::ExitStatus, time::Duration};

    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        process::{Child, ChildStdin, Command},
        time::timeout,
    };

    const READY_TIMEOUT: Duration = Duration::from_secs(3);
    const PROTOCOL_READY_PREFIX: &str = "LOCALHOUSE-PG-GUARDIAN/1 READY ";

    /// A live process-group anchor with an EOF-triggered cleanup lease.
    ///
    /// Keep this value alive for as long as the worker process tree is owned.
    /// Dropping the lease pipe causes the guardian to kill its process group.
    pub struct ProcessGroupGuardian {
        // Field order is intentional: closing the lease is the first action on drop.
        lease: Option<ChildStdin>,
        child: Child,
    }

    impl ProcessGroupGuardian {
        /// Start a guardian as a member of the worker's process group.
        ///
        /// child-tree creates a new Unix process group led by the worker, so the
        /// worker PID is the process-group ID. The worker must still be behind
        /// its start gate while this guardian joins and acknowledges readiness.
        pub async fn spawn(worker_pid: u32, job_id: uuid::Uuid) -> io::Result<Self> {
            let pgid = i32::try_from(worker_pid)
                .ok()
                .filter(|value| *value > 1)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid worker process-group id",
                    )
                })?;

            let executable = guardian_executable_path()?;
            let mut command = Command::new(executable);
            command
                .arg("--protocol=1")
                .arg("--pgid")
                .arg(pgid.to_string())
                .arg("--job-id")
                .arg(job_id.to_string())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .process_group(pgid);

            // kill_on_drop intentionally remains false. Dropping the lease must
            // let the guardian observe EOF and kill the anchored group itself.
            let mut child = command.spawn()?;
            let lease = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("guardian control pipe was not created"))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("guardian readiness pipe was not created"))?;

            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let ready = timeout(READY_TIMEOUT, reader.read_line(&mut line)).await;
            let expected = format!("{PROTOCOL_READY_PREFIX}{pgid} {job_id}");
            match ready {
                Ok(Ok(read)) if read > 0 && line.trim_end() == expected => {
                    drop(reader);
                    Ok(Self {
                        lease: Some(lease),
                        child,
                    })
                }
                Ok(Ok(_)) => {
                    drop(reader);
                    drop(lease);
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("guardian returned an invalid readiness acknowledgement: {line:?}"),
                    ))
                }
                Ok(Err(error)) => {
                    drop(reader);
                    drop(lease);
                    Err(error)
                }
                Err(_) => {
                    drop(reader);
                    drop(lease);
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "guardian did not acknowledge process-group membership",
                    ))
                }
            }
        }

        /// Close the owner lease. The guardian then kills its anchored group.
        pub fn close_lease(&mut self) {
            self.lease.take();
        }

        /// Wait for the guardian process to exit and reap it.
        pub async fn wait(&mut self) -> io::Result<ExitStatus> {
            self.child.wait().await
        }
    }

    fn guardian_executable_path() -> io::Result<PathBuf> {
        let current = std::env::current_exe()?;
        let name = "localhouse-process-guardian";

        // Cargo integration-test binaries may live several levels below
        // target/debug (for example target/debug/build/.../out). Search only
        // ancestors of our own executable directory for the sibling guardian.
        for directory in current.ancestors() {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }

        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "process guardian executable not found in an ancestor of {}",
                current.display()
            ),
        ))
    }
}

#[cfg(unix)]
pub use unix::ProcessGroupGuardian;
