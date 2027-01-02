use std::process::ExitCode;

#[cfg(unix)]
use std::{
    env,
    io::{self, Read, Write},
};

#[cfg(unix)]
fn main() -> ExitCode {
    run_guardian()
}

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("localhouse-process-guardian is supported only on Unix");
    ExitCode::from(2)
}

#[cfg(unix)]
fn run_guardian() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 5
        || args[0] != "--protocol=1"
        || args[1] != "--pgid"
        || args[3] != "--job-id"
    {
        eprintln!("invalid guardian arguments");
        return ExitCode::from(2);
    }

    let Ok(pgid) = args[2].parse::<libc::pid_t>() else {
        eprintln!("invalid process-group id");
        return ExitCode::from(2);
    };
    if pgid <= 1 {
        eprintln!("process-group id is outside the permitted range");
        return ExitCode::from(2);
    }
    let Ok(job_id) = uuid::Uuid::parse_str(&args[4]) else {
        eprintln!("invalid guardian job identity");
        return ExitCode::from(2);
    };

    // The parent uses CommandExt::process_group to join the worker's existing
    // group before exec. Refuse to act if the kernel reports another group.
    let actual_pgid = unsafe { libc::getpgrp() };
    if actual_pgid != pgid {
        eprintln!("guardian joined unexpected process group");
        return ExitCode::from(3);
    }

    println!("LOCALHOUSE-PG-GUARDIAN/1 READY {pgid} {job_id}");
    if io::stdout().flush().is_err() {
        unsafe { libc::_exit(4) };
    }

    // A clean EOF is the owner's lease-loss signal. Any unexpected control
    // byte or read error is also fail-closed: this private pipe has no commands.
    let mut input = io::stdin().lock();
    let mut byte = [0_u8; 1];
    loop {
        match input.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    // The guardian is itself a member of this group. That live membership keeps
    // the PGID from being reused before this kill syscall is issued.
    let result = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    if result == 0 {
        loop {
            unsafe { libc::pause() };
        }
    }

    let error = io::Error::last_os_error();
    let _ = writeln!(io::stderr(), "failed to kill anchored process group: {error}");
    unsafe {
        libc::kill(libc::getpid(), libc::SIGKILL);
        libc::_exit(5);
    }
}
