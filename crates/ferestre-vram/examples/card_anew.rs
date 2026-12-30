//! For the trial on a card, see `tests/card/README.md`: starts COMMAND, and gives it a
//! new card file with all that it had in the old one, as it is told on standard input.
//!
//! card_anew DIR [--advance N] [--check] [--carry] [--look] -- COMMAND...
//!
//! `anew` does it once, `out` and `in` each half of it, `wait SECONDS` waits, `faults` has the
//! calls of the first half (`faults N`: from the Nth) fail one after the other, after each of which the command must go on, and the
//! end of the input waits for the command to end. If something fails after the old file
//! is gone, the command is killed. The status is 0 only if all went well and the command
//! ended with 0.

use ferestre_vram::anew::{out, Out, Trial};
use ferestre_vram::stay_above;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

/// Have the calls of the first half fail, one each time. The program goes on after each, as if
/// nothing had been. Where thousands of calls in a row fail with the same words, as in the look at
/// all numbers, only some of them do.
fn every_fault(dir: &Path, from: i64) -> anyhow::Result<String> {
    // What came of it, but for the numbers in it. `None`: there are no more calls.
    let fail = |call: i64| -> anyhow::Result<Option<String>> {
        let trial = Trial {
            only_look: true,
            fail: Some(call),
            ..Trial::default()
        };
        let done = out(dir, &trial).map(drop);
        std::thread::sleep(Duration::from_millis(5));
        let Err(error) = done else {
            return Ok(Some("it did not matter".into()));
        };
        // The error begins with how many calls were still to come.
        let left = error.to_string();
        match left.split(' ').next().and_then(|it| it.parse::<i64>().ok()) {
            Some(left) if left >= 0 => {
                eprintln!("  it makes {} calls", call - left);
                Ok(None)
            }
            Some(_) => {
                let text = format!("{error:#}");
                let words = text.split(|it: char| it.is_ascii_hexdigit() || it == '-');
                eprintln!("  {call}: {text}");
                Ok(Some(words.collect()))
            }
            None => Err(error),
        }
    };
    let (mut call, mut step, mut tried, mut stopped) = (from, 1, 1, 1);
    let mut text = fail(from)?;
    while text.is_some() {
        let next = fail(call + step)?;
        tried += 1;
        stopped += i32::from(next.as_deref().is_some_and(|it| it != "it did not matter"));
        if next == text {
            (call, step) = (call + step, (step * 2).min(4096));
        } else if step > 1 {
            // It has changed somewhere between.
            step /= 2;
        } else {
            (call, text) = (call + 1, next);
        }
    }
    Ok(format!(
        "{tried} of {call} calls failed, {stopped} of these stopped it, and it goes on"
    ))
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        eprintln!("card_anew DIR [--advance N] [--check] [--carry] [--look] -- COMMAND...");
        return ExitCode::from(2);
    };
    let mut trial = Trial::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--advance" => {
                let number = args.next().and_then(|it| it.parse().ok());
                trial.how.advance = number.expect("a number");
            }
            "--check" => trial.how.check = true,
            "--carry" => trial.carry = true,
            "--look" => trial.only_look = true,
            "--" => break,
            other => panic!("{other}?"),
        }
    }
    stay_above().expect("a subreaper");
    let program = args.next().expect("a command");
    let mut child = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .spawn()
        .expect("the command starts");
    let mut held: Option<Out> = None;
    let mut work = |step: &str| -> anyhow::Result<()> {
        let mut told = String::new();
        if step != "in" {
            let (now, text) = out(&dir, &trial)?;
            (held, told) = (now, text);
        }
        if step != "out" {
            if let Some(out) = held.take() {
                told = format!("{told}\n{}", out.back(&trial)?);
            }
        }
        eprintln!("{step}: ok\n{told}");
        Ok(())
    };
    let mut good = true;
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("readable input");
        match line.split_once(' ').unwrap_or((&line, "")) {
            ("wait", time) => {
                std::thread::sleep(Duration::from_secs_f64(time.parse().expect("seconds")))
            }
            ("faults", from) => match every_fault(&dir, from.parse().unwrap_or(0)) {
                Ok(text) => eprintln!("faults: {text}"),
                Err(error) => {
                    eprintln!("faults: FAILED {error:#}");
                    good = false;
                    break;
                }
            },
            (step @ ("anew" | "out" | "in"), _) => {
                if let Err(error) = work(step) {
                    eprintln!("{step}: FAILED {error:#}");
                    good = false;
                    break;
                }
            }
            _ => eprintln!("{line}?"),
        }
    }
    let status = child.wait().expect("a child to wait for");
    eprintln!("anew: the command ended with {status}");
    ExitCode::from(u8::from(!(good && status.success())))
}
