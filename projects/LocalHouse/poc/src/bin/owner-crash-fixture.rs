use std::{env, path::PathBuf, process::ExitCode, time::Duration};

#[cfg(target_os = "linux")]
use localhouse_rust_poc::supervisor::JobStatus;
use localhouse_rust_poc::supervisor::ProcessSupervisor;
use tokio::time::{sleep, timeout};

fn worker_path() -> PathBuf {
    let executable = env::current_exe().expect("owner fixture executable path");
    let directory = executable.parent().expect("owner fixture directory");
    let name = if cfg!(windows) {
        "localhouse-worker-fixture.exe"
    } else {
        "localhouse-worker-fixture"
    };
    directory.join(name)
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(marker) = args.next().map(PathBuf::from) else {
        eprintln!(
            "usage: localhouse-owner-crash-fixture <marker-path> [--force-cgroup-owner-crash]"
        );
        return ExitCode::from(2);
    };
    let force_cgroup_owner_crash = args.any(|argument| argument == "--force-cgroup-owner-crash");
    if force_cgroup_owner_crash && env::var("LOCALHOUSE_RUN_CGROUP_RECOVERY").as_deref() != Ok("1")
    {
        eprintln!("--force-cgroup-owner-crash requires LOCALHOUSE_RUN_CGROUP_RECOVERY=1");
        return ExitCode::from(2);
    }

    let supervisor = ProcessSupervisor::new(worker_path(), 1, 1, Duration::from_secs(20));

    let submitted = match supervisor
        .submit_tree_probe(marker.clone(), 8_000, 2_000)
        .await
    {
        Ok(job) => job,
        Err(error) => {
            eprintln!("failed to submit owner-crash probe: {error}");
            return ExitCode::from(3);
        }
    };

    let ready = timeout(Duration::from_secs(8), async {
        loop {
            if let Some(job) = supervisor.get(submitted.id).await
                && job.message == "Grandchild spawned"
            {
                let backend = job
                    .containment
                    .as_ref()
                    .map(|info| info.backend.as_str())
                    .unwrap_or("unknown");
                return backend.to_owned();
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    let backend = match ready {
        Ok(backend) => backend,
        Err(_) => {
            eprintln!("worker did not confirm grandchild startup");
            let _ = supervisor.cancel(submitted.id).await;
            return ExitCode::from(4);
        }
    };

    println!(
        "LOCALHOUSE-OWNER-CRASH/1 READY {} {}",
        backend, submitted.id
    );
    if let Err(error) = std::io::Write::flush(&mut std::io::stdout()) {
        eprintln!("failed to flush owner readiness: {error}");
        let _ = supervisor.cancel(submitted.id).await;
        return ExitCode::from(5);
    }

    // The hosted Ubuntu runner may provide delegated cgroup v2. The cgroup
    // backend intentionally has no per-job guardian in P3.5.2, so do not
    // force-kill this owner and orphan its worker in that environment. Let
    // the grandchild write its marker, then cancel and clean the job normally.
    #[cfg(target_os = "linux")]
    if backend == "linux_cgroup_v2" && !force_cgroup_owner_crash {
        sleep(Duration::from_millis(2_500)).await;
        let _ = supervisor.cancel(submitted.id).await;
        let terminal = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(job) = supervisor.get(submitted.id).await
                    && job.status.is_terminal()
                {
                    break job.status;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        return match terminal {
            Ok(JobStatus::Cancelled | JobStatus::Completed) => {
                println!(
                    "SKIP: delegated cgroup v2 owner-crash behavior requires separate recovery validation"
                );
                ExitCode::SUCCESS
            }
            Ok(status) => {
                eprintln!(
                    "cgroup owner-crash safe-skip cleanup ended in unexpected state: {status:?}"
                );
                ExitCode::from(6)
            }
            Err(_) => {
                eprintln!("cgroup owner-crash safe-skip cleanup did not reach a terminal state");
                ExitCode::from(7)
            }
        };
    }

    // The integration test forcibly terminates this process after reading the
    // readiness line. Do not perform graceful supervisor shutdown here.
    std::future::pending::<()>().await;
    ExitCode::SUCCESS
}
