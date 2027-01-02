use std::{
    env, fs,
    io::{Read, Write},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

use serde_json::json;
use tokio::time::sleep;

#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
static CPU_LIMIT_SIGNAL_RECEIVED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
extern "C" fn handle_sigxcpu(_signal: libc::c_int) {
    CPU_LIMIT_SIGNAL_RECEIVED.store(true, Ordering::Relaxed);
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut duration_ms = 3_000_u64;
    let mut steps = 10_u8;
    let mut marker_path: Option<String> = None;
    let mut grandchild_delay_ms = 1_000_u64;
    let mut parent_duration_ms = 0_u64;
    let mut grandchild_mode: Option<(String, u64)> = None;
    let mut flood_stderr_bytes = 0_usize;
    let mut flood_stdout_bytes = 0_usize;
    let mut wait_for_release = false;
    let mut memory_mib = 0_usize;
    let mut cpu_burn_ms = 0_u64;
    let mut child_probe_count = 0_usize;
    let mut observe_cpu_limit_signal = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--wait-for-release" => {
                wait_for_release = true;
            }
            "--observe-cpu-limit-signal" => {
                observe_cpu_limit_signal = true;
            }
            "--memory-mib" => {
                let Some(value) = args.next().and_then(|v| v.parse::<usize>().ok()) else {
                    eprintln!("invalid --memory-mib");
                    return ExitCode::from(2);
                };
                if value > 4096 {
                    eprintln!("--memory-mib exceeds fixture safety ceiling");
                    return ExitCode::from(2);
                }
                memory_mib = value;
            }
            "--cpu-burn-ms" => {
                let Some(value) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("invalid --cpu-burn-ms");
                    return ExitCode::from(2);
                };
                if value > 10_000 {
                    eprintln!("--cpu-burn-ms exceeds fixture safety ceiling");
                    return ExitCode::from(2);
                }
                cpu_burn_ms = value;
            }
            "--child-probe-count" => {
                let Some(value) = args.next().and_then(|v| v.parse::<usize>().ok()) else {
                    eprintln!("invalid --child-probe-count");
                    return ExitCode::from(2);
                };
                if value > 256 {
                    eprintln!("--child-probe-count exceeds fixture safety ceiling");
                    return ExitCode::from(2);
                }
                child_probe_count = value;
            }
            "--duration-ms" => {
                let Some(value) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("invalid --duration-ms");
                    return ExitCode::from(2);
                };
                duration_ms = value;
            }
            "--steps" => {
                let Some(value) = args.next().and_then(|v| v.parse::<u8>().ok()) else {
                    eprintln!("invalid --steps");
                    return ExitCode::from(2);
                };
                steps = value;
            }
            "--spawn-grandchild-marker" => {
                marker_path = args.next();
                if marker_path.is_none() {
                    eprintln!("missing marker path");
                    return ExitCode::from(2);
                }
            }
            "--grandchild-delay-ms" => {
                let Some(value) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("invalid --grandchild-delay-ms");
                    return ExitCode::from(2);
                };
                grandchild_delay_ms = value;
            }
            "--parent-duration-ms" => {
                let Some(value) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("invalid --parent-duration-ms");
                    return ExitCode::from(2);
                };
                parent_duration_ms = value;
            }
            "--flood-stderr-bytes" => {
                let Some(value) = args.next().and_then(|v| v.parse::<usize>().ok()) else {
                    eprintln!("invalid --flood-stderr-bytes");
                    return ExitCode::from(2);
                };
                flood_stderr_bytes = value;
            }
            "--flood-stdout-bytes" => {
                let Some(value) = args.next().and_then(|v| v.parse::<usize>().ok()) else {
                    eprintln!("invalid --flood-stdout-bytes");
                    return ExitCode::from(2);
                };
                flood_stdout_bytes = value;
            }
            "--grandchild-write-marker" => {
                let Some(path) = args.next() else {
                    eprintln!("missing grandchild marker path");
                    return ExitCode::from(2);
                };
                let Some(delay) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("invalid grandchild delay");
                    return ExitCode::from(2);
                };
                grandchild_mode = Some((path, delay));
            }
            _ => {
                eprintln!("unknown argument");
                return ExitCode::from(2);
            }
        }
    }

    if wait_for_release {
        let mut release = [0_u8; 1];
        match std::io::stdin().read_exact(&mut release) {
            Ok(()) if release[0] == b'R' => {}
            _ => {
                eprintln!("worker was not released by supervisor");
                return ExitCode::from(8);
            }
        }
    }

    if observe_cpu_limit_signal {
        #[cfg(target_os = "macos")]
        unsafe {
            let previous = libc::signal(
                libc::SIGXCPU,
                handle_sigxcpu as *const () as libc::sighandler_t,
            );
            if previous == libc::SIG_ERR {
                eprintln!(
                    "failed to install SIGXCPU observer: {}",
                    std::io::Error::last_os_error()
                );
                return ExitCode::from(10);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            eprintln!("--observe-cpu-limit-signal is supported only on macOS");
            return ExitCode::from(2);
        }
    }

    if memory_mib > 0 {
        let mut blocks = Vec::with_capacity(memory_mib);
        for _ in 0..memory_mib {
            let mut block = Vec::new();
            if let Err(error) = block.try_reserve_exact(1024 * 1024) {
                eprintln!(
                    "memory allocation rejected after {} MiB: {error}",
                    blocks.len()
                );
                println!(
                    "{}",
                    json!({
                        "probe": "memory",
                        "allocated_mib": blocks.len(),
                        "allocation_rejected": true
                    })
                );
                let _ = std::io::stdout().flush();
                return ExitCode::from(11);
            }
            block.resize(1024 * 1024, 0);
            block.iter_mut().step_by(4096).for_each(|byte| *byte = 0xA5);
            blocks.push(block);
        }
        println!("{}", json!({"probe":"memory","allocated_mib":blocks.len()}));
        let _ = std::io::stdout().flush();
        std::hint::black_box(&blocks);
    }
    if cpu_burn_ms > 0 {
        let until = std::time::Instant::now() + Duration::from_millis(cpu_burn_ms);
        let mut value = 0_u64;
        while std::time::Instant::now() < until {
            #[cfg(target_os = "macos")]
            if observe_cpu_limit_signal && CPU_LIMIT_SIGNAL_RECEIVED.load(Ordering::Relaxed) {
                break;
            }
            value = value.wrapping_mul(1664525).wrapping_add(1013904223);
        }
        #[cfg(target_os = "macos")]
        let signal_observed =
            observe_cpu_limit_signal && CPU_LIMIT_SIGNAL_RECEIVED.load(Ordering::Relaxed);
        #[cfg(not(target_os = "macos"))]
        let signal_observed = false;

        if signal_observed {
            println!(
                "{}",
                json!({
                    "probe": "cpu",
                    "elapsed_ms": cpu_burn_ms,
                    "checksum": value,
                    "rlimit_cpu_signal": "SIGXCPU"
                })
            );
        } else {
            println!(
                "{}",
                json!({"probe":"cpu","elapsed_ms":cpu_burn_ms,"checksum":value})
            );
        }
        let _ = std::io::stdout().flush();
    }
    if child_probe_count > 0 {
        let executable = env::current_exe().expect("worker executable path");
        let mut children = Vec::new();
        for _ in 0..child_probe_count {
            match Command::new(&executable)
                .arg("--duration-ms")
                .arg("30000")
                .arg("--steps")
                .arg("1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => children.push(child),
                Err(error) => {
                    println!(
                        "{}",
                        json!({"probe":"processes","spawned":children.len(),"spawn_error":error.to_string()})
                    );
                    let _ = std::io::stdout().flush();
                    for mut child in children {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    // A shortfall is an observable probe failure. The caller can
                    // distinguish a quota-rejected spawn from a completed probe.
                    return ExitCode::from(9);
                }
            }
        }
        println!("{}", json!({"probe":"processes","spawned":children.len()}));
        let _ = std::io::stdout().flush();
        for mut child in children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    if let Some((path, delay)) = grandchild_mode {
        sleep(Duration::from_millis(delay)).await;
        if let Err(error) = fs::write(path, b"grandchild survived process-tree stop") {
            eprintln!("failed to write marker: {error}");
            return ExitCode::from(3);
        }
        return ExitCode::SUCCESS;
    }

    if let Some(marker_path) = marker_path {
        let executable = match env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                eprintln!("cannot resolve worker executable: {error}");
                return ExitCode::from(4);
            }
        };
        let mut command = Command::new(executable);
        command
            .arg("--grandchild-write-marker")
            .arg(marker_path)
            .arg(grandchild_delay_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        if let Err(error) = command.spawn() {
            eprintln!("failed to spawn grandchild: {error}");
            return ExitCode::from(5);
        }
        println!(
            "{}",
            json!({"progress_percent": 10, "message": "Grandchild spawned"})
        );
        let _ = std::io::stdout().flush();
        if parent_duration_ms > 0 {
            sleep(Duration::from_millis(parent_duration_ms)).await;
        }
        return ExitCode::SUCCESS;
    }

    if flood_stderr_bytes > 0 {
        let chunk = vec![b'E'; 8192];
        let mut remaining = flood_stderr_bytes;
        while remaining > 0 {
            let count = remaining.min(chunk.len());
            if let Err(error) = std::io::stderr().write_all(&chunk[..count]) {
                eprintln!("stderr flood write failed: {error}");
                return ExitCode::from(6);
            }
            remaining -= count;
        }
    }
    if flood_stdout_bytes > 0 {
        let chunk = vec![b'X'; 8192];
        let mut remaining = flood_stdout_bytes;
        while remaining > 0 {
            let count = remaining.min(chunk.len());
            if let Err(error) = std::io::stdout().write_all(&chunk[..count]) {
                eprintln!("stdout flood write failed: {error}");
                return ExitCode::from(7);
            }
            remaining -= count;
        }
        println!();
    }

    if steps == 0 {
        eprintln!("steps must be greater than zero");
        return ExitCode::from(2);
    }

    let interval = Duration::from_millis(duration_ms / u64::from(steps));
    for step in 1..=steps {
        sleep(interval).await;
        let progress_percent = (u16::from(step) * 100 / u16::from(steps)) as u8;
        println!(
            "{}",
            json!({
                "progress_percent": progress_percent,
                "message": format!("Demo worker step {step}/{steps}")
            })
        );
    }

    ExitCode::SUCCESS
}
