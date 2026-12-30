//! Show what the in-game bar would: a launch's frame rate, twice a second.
//!
//!     cargo run -p ferestre-core --example frames -- create DIR
//!     cargo run -p ferestre-core --example frames -- env LAYER_DIR
//!     cargo run -p ferestre-core --example frames -- read DIR [SECONDS]
//!
//! `create` makes an empty `frames` file, `env` prints the variables that load
//! the layer, one `NAME=value` a line, and `read` prints one JSON object a
//! reading. Used by `tests/run-frames-layer-tests.py`.

use ferestre_core::frames::{create, layer_environment, Reader, Reading};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["create", dir] => {
            create(Path::new(dir))?;
        }
        ["env", dir] => {
            let env = layer_environment(Path::new(dir), |name| std::env::var(name).ok());
            for (name, value) in env.ok_or_else(|| anyhow::anyhow!("unusable directory"))? {
                println!("{name}={value}");
            }
        }
        ["read", dir] => read(dir, 0.0)?,
        ["read", dir, seconds] => read(dir, seconds.parse()?)?,
        _ => anyhow::bail!("usage: frames create DIR | env LAYER_DIR | read DIR [SECONDS]"),
    }
    Ok(())
}

fn read(dir: &str, seconds: f64) -> anyhow::Result<()> {
    let reader = Reader::open(Path::new(dir))?;
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        let json = match reader.read()? {
            Reading::Waiting => serde_json::json!({"state": "waiting"}),
            Reading::Stale { pid, idle } => serde_json::json!({
                "state": "stale", "pid": pid, "idle_ms": idle.as_millis() as u64,
            }),
            Reading::Live(stats) => serde_json::json!({
                "state": "live", "pid": stats.pid, "total": stats.total, "fps": stats.fps,
                "frame_ms": stats.frame_time.as_secs_f64() * 1e3,
                "low_ms": stats.low_frame_time.as_secs_f64() * 1e3,
                "low_fps": stats.low_fps(),
            }),
        };
        println!("{json}");
        if Instant::now() >= end {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
