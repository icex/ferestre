//! For `tests/suspend_vram.py` and `tests/suspend_memory.py`: moves the memory of
//! the control group `CGROUP` to files in `DIR`, as it is told on standard input. Started before
//! the program in the group, which it starts itself, it is its ancestor.
//!
//! vram_move CGROUP DIR [COMMAND...]
//!
//! `out` (after an error the program goes on), `out-linux` (the same for a game that is a
//! Linux program), `back SECONDS`, `adopt`, `fail N`
//! (the call after N more to the kernel fails; `fail N MANY`: and those after it, MANY in all), `careless` (a kill can do harm at
//! any time), `patient` (however slow the disk is), `all-trace` (go on as where any program may trace any other), `over`,
//! and an end of the input. Each is answered by one line.

use ferestre_vram::{adopt, faults, out, stay_above, Found, Held, Program};
use std::io::{BufRead, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(cgroup), Some(dir)) = (args.next(), args.next()) else {
        eprintln!("vram_move CGROUP DIR [COMMAND...]");
        return ExitCode::from(2);
    };
    let (cgroup, dir) = (PathBuf::from(cgroup), PathBuf::from(dir));
    stay_above().expect("a subreaper");
    let child = args.next().map(|program| {
        let procs = cgroup.join("cgroup.procs");
        let mut command = Command::new(program);
        command.args(args).stdin(std::process::Stdio::null());
        // Safety: one write to a file.
        unsafe { command.pre_exec(move || std::fs::write(&procs, "0")) };
        let child = command.spawn().expect("the command starts");
        println!("started {}", child.id());
        child
    });
    let mut held: Option<Held> = None;
    let mut back: Option<Held> = None;
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("readable input");
        let (what, value) = line.split_once(' ').unwrap_or((&line, "0"));
        let began = Instant::now();
        let answer = match (what, &held) {
            ("out" | "out-linux", None) => {
                let program = match what {
                    "out" => Program::Windows,
                    _ => Program::Linux,
                };
                if let Some(it) = back.take() {
                    it.leave();
                }
                let (it, outcome) = out(&cgroup, &dir, program, || {});
                held = it;
                let stays = |why: &Option<String>| why.clone().unwrap_or_default();
                let (card, normal) = (stays(&outcome.graphics_stay), stays(&outcome.memory_stays));
                if held.is_none() {
                    let _ = std::fs::write(cgroup.join("cgroup.freeze"), "0");
                    Err(anyhow::anyhow!("{card} | {normal}"))
                } else {
                    let (graphics, memory) = (outcome.graphics, outcome.memory);
                    let (gone, written) = (memory.bytes, memory.written);
                    Ok(format!(
                        "{graphics:?} {card} | gone={gone} written={written} {normal}"
                    ))
                }
            }
            ("adopt", None) => adopt(&cgroup).map(|it| match it {
                Found::Nothing => "nothing".into(),
                Found::Shut => "shut".into(),
                Found::Held(it) => {
                    held = Some(it);
                    "held".into()
                }
            }),
            ("back", Some(it)) => {
                let patience = Duration::from_secs(value.parse().expect("a number"));
                it.fetch(patience).and_then(|()| it.go_on()).map(|()| {
                    back = held.take();
                    String::new()
                })
            }
            ("careless", _) => {
                faults::be_careless();
                Ok(String::new())
            }
            ("patient", _) => {
                faults::be_patient();
                Ok(String::new())
            }
            ("all-trace", _) => {
                faults::let_all_trace();
                Ok(String::new())
            }
            ("over", Some(it)) => Ok(it.is_over().to_string()),
            ("fail", _) => {
                let (after, many) = value.split_once(' ').unwrap_or((value, "1"));
                let number = |text: &str| text.parse().expect("a number");
                let left = faults::fail_after(number(after), number(many));
                Ok(left.to_string())
            }
            _ => Ok("not now".into()),
        };
        let took = began.elapsed().as_secs_f64();
        match answer {
            Ok(text) => println!("ok {took:.3} {text}"),
            Err(error) => println!("no {took:.3} {error:#}"),
        }
        let _ = std::io::stdout().flush();
    }
    drop(held);
    if let Some(mut child) = child {
        let _ = child.wait();
    }
    ExitCode::SUCCESS
}
