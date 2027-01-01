use std::{env, process::ExitCode, time::Duration};

use serde_json::json;
use tokio::time::sleep;

#[tokio::main]
async fn main() -> ExitCode {
    let mut duration_ms = 3_000_u64;
    let mut steps = 10_u8;
    let mut args = env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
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
            _ => {
                eprintln!("unknown argument");
                return ExitCode::from(2);
            }
        }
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
