//! For the trial on a card, see `tests/card/README.md`, and not a part of Ferestre: takes
//! all that running programs have on an AMD card down to a file, closes their
//! card file, opens a new one in its place, and builds the same there, with the two halves of
//! [`crate::whole`]. The programs stay in memory.

use crate::faults;
use crate::store::Store;
use crate::whole::{self, Carry, How, State};
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::time::{Duration, Instant};

const TRIES: usize = 8;

#[derive(Default)]
pub struct Trial {
    pub how: How,
    /// Hand over what the desktop has too, instead of refusing it.
    pub carry: bool,
    /// Take all out, and change nothing in the program.
    pub only_look: bool,
    /// Have this call of [`whole::take`] fail. The program must go on as if nothing had been.
    pub fail: Option<i64>,
}

/// What was taken out, with the programs' card closed.
pub struct Out {
    pids: Vec<i32>,
    state: State,
    store: Store,
    carry: Option<Carry>,
}

/// The first half, for the programs that this process has started. The text is for a
/// person to read. After an error whose text begins with "LOST" they must be ended.
pub fn out(dir: &Path, trial: &Trial) -> Result<(Option<Out>, String)> {
    let began = Instant::now();
    let pids = whole::below(std::process::id() as i32);
    whole::stand_still(&pids)?;
    // As ferestre-room does it: a thread may be stopped where it asks for something.
    for _ in 0..TRIES {
        if trial.carry || whole::is_ready(&pids).unwrap_or(true) {
            break;
        }
        whole::go_on(&pids);
        std::thread::sleep(Duration::from_millis(20));
        whole::stand_still(&pids)?;
    }
    let mut carry = trial.carry.then(Carry::default);
    let taken = (|| {
        // As large as it can get.
        let store = Store::new(dir, whole::size(&pids)?)?;
        faults::fail_after(trial.fail.unwrap_or(-1), 1);
        let state = whole::take_with(&pids, &store, carry.as_mut());
        let left = faults::fail_after(-1, 1);
        let state = state.with_context(|| format!("{left} left"))?;
        // Whoever goes through all of them has come to the end.
        ensure!(trial.fail.is_none() || left < 0, "{left} left");
        std::fs::write(dir.join("state.json"), state.write()?)?;
        Ok((store, state))
    })();
    let (store, state) = match taken {
        Ok(taken) if !trial.only_look => taken,
        other => {
            whole::go_on(&pids);
            return other.map(|(_, state)| (None, state.text()));
        }
    };
    whole::close(&state, &pids).context("LOST")?;
    let text = format!(
        "{:7.3} out: {}",
        began.elapsed().as_secs_f64(),
        state.text()
    );
    let out = Out {
        pids,
        state,
        store,
        carry,
    };
    Ok((Some(out), text))
}

impl Out {
    /// The second half, from the file alone.
    pub fn back(self, trial: &Trial) -> Result<String> {
        let began = Instant::now();
        let state = State::read(&self.state.write()?)?;
        whole::build_with(
            &state,
            &self.store,
            &self.pids,
            &trial.how,
            self.carry.as_ref(),
        )
        .context("LOST")?;
        whole::go_on(&self.pids);
        Ok(format!("{:7.3} in", began.elapsed().as_secs_f64()))
    }
}
