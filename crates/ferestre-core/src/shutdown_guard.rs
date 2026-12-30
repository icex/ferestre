//! What stands between a shutdown, a restart or a sign-out and the suspended
//! games, which end with it: a process of its own, `ferestre shutdown-guard`.
//!
//! A launch starts it when its game is suspended, whoever did that, and it ends
//! with the last suspended game. There is one per user, whatever number of games
//! are suspended, and it needs neither Ferestre's window nor the launch that
//! started it. All it holds goes with it, however it ends.
//!
//! What it does is in `ferestre-gui`, because it may have to show a window.
//! Here is what it says, and when it must not be in the way.

use crate::bar::next;
use crate::human_bytes;
use crate::paths::Paths;
use crate::running;
use crate::suspend::at_end::Step;
use crate::suspend::Game;
use std::path::{Path, PathBuf};

/// What `ferestre-gui` is called with to be the guard.
pub const ARGUMENT: &str = "--shutdown-guard";
/// Percent of a battery below which the computer has to be able to shut down.
const NEARLY_EMPTY: u32 = 10;

/// What the guard of a state folder holds for as long as it is there.
pub fn lock_file(state_dir: &Path) -> PathBuf {
    state_dir.join("shutdown-guard.lock")
}

/// Whether there is one. It looks for suspended games once more after it has let go of that
/// file, so whoever has suspended one and asks after that can go by the answer.
pub fn is_there(state_dir: &Path) -> bool {
    running::is_locked(&lock_file(state_dir))
}

/// Start a guard. A second one ends by itself.
pub fn start() -> std::io::Result<()> {
    let paths = Paths::from_env().map_err(std::io::Error::other)?;
    next::start_ferestre(&paths, &["shutdown-guard"])
}

/// What is lost, for a list of the desktop's: GNOME shows about the first 30
/// letters.
pub fn reason(games: &[Game]) -> String {
    let names: Vec<&str> = games.iter().map(|game| game.record.name.as_str()).collect();
    match names.as_slice() {
        [name] => format!("1 suspended game loses what is not saved: {name}"),
        names => format!(
            "{} suspended games lose what is not saved: {}",
            names.len(),
            names.join(", ")
        ),
    }
}

/// The same with what to do about it, for somebody in a terminal.
pub fn lock_reason(games: &[Game]) -> String {
    format!(
        "{}. Resume and save, or end them; \"ferestre suspended\" lists them",
        reason(games)
    )
}

/// For where nothing asks before a shutdown.
pub fn beforehand(games: &[Game]) -> String {
    format!(
        "{}. Save before you shut down, restart or sign out: nothing asks you then. A shutdown \
         or restart may be refused until no game is suspended.",
        reason(games)
    )
}

/// What the window asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Asked {
    /// Games that would be lost, and how many of them can be saved to the disk now.
    pub games: usize,
    pub can_be_saved: usize,
    /// Suspended games that are on the disk already.
    pub kept: usize,
    /// Those that a save has just failed for.
    pub failed: usize,
    /// The shutdown waits for an answer.
    pub goes_on: bool,
    /// The setting that keeps games over a restart is on.
    pub is_on: bool,
    /// They are saved to an SSD, not to another kind of drive.
    pub to_ssd: bool,
}

/// How to have games kept from now on.
const TURN_ON: &str =
    "To have Windows games kept over a restart, turn on Settings → Suspend games → \
                       Keep suspended games after a restart (experimental). It counts for games \
                       that are started after that.";

impl Asked {
    /// "SSD", or "disk" where it is none.
    fn drive(&self) -> &'static str {
        if self.to_ssd {
            "SSD"
        } else {
            "disk"
        }
    }

    /// The heading and the text of the window.
    pub fn question(&self) -> (String, String) {
        let is_one = self.games == 1;
        let heading = match (self.failed, self.games) {
            (0, 1) => "1 game is suspended".to_string(),
            (0, many) => format!("{many} games are suspended"),
            (1, _) => "1 game could not be saved".to_string(),
            (many, _) => format!("{many} games could not be saved"),
        };
        let mut said = Vec::new();
        if self.failed > 0 {
            said.push("Nothing was ended.".to_string());
            if self.goes_on {
                said.push("The computer waits for your answer.".into());
            }
        } else if !self.goes_on {
            said.push("Nothing was ended.".into());
        }
        let ends = "A shutdown, restart or sign-out ends";
        let saved = |them: &str, they: &str| {
            let drive = self.drive();
            format!("Ferestre can save {them} to the {drive} first, and {they} on from there.")
        };
        if self.can_be_saved == 0 {
            let (them, have) = if is_one {
                ("it", "it has")
            } else {
                ("them", "they have")
            };
            said.push(format!("{ends} {them}, and what {have} not saved is lost."));
        } else if self.can_be_saved == self.games {
            let [is, them, go] = match is_one {
                true => ["It is", "it", "it goes"],
                false => ["They are", "them", "they go"],
            };
            said.push(format!(
                "{is} only in memory, and a shutdown, restart or sign-out ends {them}."
            ));
            said.push(saved(them, go));
        } else {
            let some = match self.can_be_saved {
                1 => "1 of them".to_string(),
                many => format!("{many} of them"),
            };
            said.push(format!("{ends} them."));
            said.push(saved(
                &some,
                if self.can_be_saved == 1 {
                    "it goes"
                } else {
                    "they go"
                },
            ));
            let rest = self.games - self.can_be_saved;
            let (rest, have) = if rest == 1 {
                ("The other one", "it has")
            } else {
                ("The others", "they have")
            };
            said.push(format!(
                "{rest} cannot be saved: what {have} not saved is lost."
            ));
        }
        said.push("Resume a game to save in it first.".into());
        match self.kept {
            0 => {}
            1 => said.push("1 more suspended game is on the disk already and stays there.".into()),
            many => said.push(format!(
                "{many} more suspended games are on the disk already and stay there."
            )),
        }
        if !self.is_on {
            said.push(TURN_ON.into());
        }
        (heading, said.join(" "))
    }

    /// The button that saves them, if any can be.
    pub fn save(&self) -> Option<String> {
        let what = match (self.failed, self.goes_on) {
            (0, true) => format!("Save to {} and continue", self.drive()),
            (0, false) => format!("Save to {}", self.drive()),
            (_, true) => "Try again and continue".into(),
            (_, false) => "Try again".into(),
        };
        (self.can_be_saved > 0).then_some(what)
    }

    /// The button that ends them. Nothing says which of the three the desktop is about to do.
    pub fn close(&self) -> &'static str {
        match (self.can_be_saved + self.failed, self.games) {
            (0, _) => "Shut down or sign out anyway",
            (_, 1) => "Close game and continue",
            _ => "Close games and continue",
        }
    }
}

/// "Goes on by itself in 1:05". It saves the games first if it can.
pub fn countdown(seconds: u64, saves: bool) -> String {
    let what = if saves {
        "Saves and goes on"
    } else {
        "Goes on"
    };
    format!("{what} by itself in {}:{:02}", seconds / 60, seconds % 60)
}

/// What stands on a game that cannot be saved.
pub fn why_not(why: &str) -> String {
    format!("Cannot be saved: {why}")
}

/// What a save has come to, of about `needs` bytes.
pub fn progress(step: Step, needs: u64) -> String {
    match step {
        Step::Waits => "Getting ready…".into(),
        Step::Writes(done) if needs > done => {
            format!("{} of about {}", human_bytes(done), human_bytes(needs))
        }
        Step::Writes(done) => format!("{} written", human_bytes(done)),
        Step::Checks(0) => "Checking what was written…".into(),
        Step::Checks(done) => format!("Checking what was written: {}", human_bytes(done)),
    }
}

/// Whether the computer runs on a battery that is nearly empty: whatever then
/// shuts it down must be able to, or all is lost and not only the games.
/// `supplies` is `/sys/class/power_supply`.
pub fn is_battery_nearly_empty(supplies: &Path) -> bool {
    let all = std::fs::read_dir(supplies).into_iter().flatten().flatten();
    all.map(|entry| entry.path()).any(|supply| {
        let read = |name: &str| {
            let text = std::fs::read_to_string(supply.join(name)).unwrap_or_default();
            text.trim().to_string()
        };
        // A mouse or a controller has the scope "Device".
        matches!(read("type").as_str(), "Battery" | "UPS")
            && read("scope") != "Device"
            && read("status") == "Discharging"
            && read("capacity")
                .parse()
                .is_ok_and(|left: u32| left <= NEARLY_EMPTY)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suspend::State;

    fn game(name: &str) -> Game {
        let record = serde_json::json!({
            "id": "0123456789abcdef", "product-id": "LOCAL-X", "name": name,
            "prefix": "/games/x/pfx", "boot": "", "run": 1, "run-started": 1,
        });
        Game {
            record: serde_json::from_value(record).unwrap(),
            state: State::Suspended,
        }
    }

    #[test]
    fn what_is_lost_comes_first_and_every_game_is_named() {
        let one = reason(&[game("Tiny Farm")]);
        assert_eq!(one, "1 suspended game loses what is not saved: Tiny Farm");
        let two = reason(&[game("Tiny Farm"), game("Made-up Racer")]);
        assert!(two.starts_with("2 suspended games lose what is"), "{two}");
        assert!(two.ends_with("Tiny Farm, Made-up Racer"), "{two}");
    }

    #[test]
    fn the_window_says_whether_the_shutdown_waits() {
        let mut asked = Asked {
            games: 1,
            goes_on: true,
            is_on: true,
            ..Asked::default()
        };
        let (heading, text) = asked.question();
        assert_eq!(heading, "1 game is suspended");
        assert!(text.contains("ends it, and what it has not saved is lost"));
        assert!(!text.contains("Settings"));
        assert_eq!(asked.save(), None);
        assert_eq!(asked.close(), "Shut down or sign out anyway");
        (asked.games, asked.goes_on, asked.is_on) = (3, false, false);
        let (heading, text) = asked.question();
        assert_eq!(heading, "3 games are suspended");
        assert!(text.starts_with("Nothing was ended. ") && text.contains("they have not saved"));
        assert!(text.ends_with(TURN_ON), "{text}");
        assert_eq!(countdown(65, false), "Goes on by itself in 1:05");
        assert_eq!(countdown(5, true), "Saves and goes on by itself in 0:05");
    }

    #[test]
    fn the_window_offers_to_save_only_what_can_be_saved() {
        let mut asked = Asked {
            games: 1,
            can_be_saved: 1,
            goes_on: true,
            is_on: true,
            to_ssd: true,
            ..Asked::default()
        };
        let (_, text) = asked.question();
        assert!(
            text.starts_with("It is only in memory, and a shutdown, restart or sign-out ends it.")
        );
        assert!(
            text.contains("save it to the SSD first, and it goes on from there"),
            "{text}"
        );
        assert!(!text.contains("is lost"), "{text}");
        assert_eq!(asked.save().unwrap(), "Save to SSD and continue");
        assert_eq!(asked.close(), "Close game and continue");
        (asked.games, asked.to_ssd, asked.kept) = (3, false, 1);
        let (_, text) = asked.question();
        assert!(
            text.contains("save 1 of them to the disk first, and it goes on"),
            "{text}"
        );
        assert!(text.contains("The others cannot be saved: what they have not saved is lost."));
        assert!(text.ends_with("1 more suspended game is on the disk already and stays there."));
        (asked.can_be_saved, asked.failed) = (0, 1);
        let (heading, text) = asked.question();
        assert_eq!(heading, "1 game could not be saved");
        assert!(text.starts_with("Nothing was ended. The computer waits for your answer."));
        assert_eq!(
            (asked.save(), asked.close()),
            (None, "Close games and continue")
        );
        assert_eq!(
            progress(Step::Writes(1 << 30), 2 << 30),
            "1.1 GB of about 2.1 GB"
        );
        assert_eq!(progress(Step::Writes(3 << 30), 2 << 30), "3.2 GB written");
    }

    #[test]
    fn only_the_computers_own_battery_counts_and_only_when_it_runs_down() {
        let root = tempfile::tempdir().unwrap();
        let set = |name: &str, files: &[(&str, &str)]| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, text) in files {
                std::fs::write(dir.join(file), format!("{text}\n")).unwrap();
            }
        };
        let is_low = || is_battery_nearly_empty(root.path());
        assert!(!is_low() && !is_battery_nearly_empty(&root.path().join("none")));
        set("AC", &[("type", "Mains"), ("online", "0")]);
        let low = [("status", "Discharging"), ("capacity", "4")];
        set("mouse", &[("type", "Battery"), ("scope", "Device")]);
        set("mouse", &low);
        assert!(!is_low());
        set("BAT0", &[("type", "Battery")]);
        set("BAT0", &low);
        assert!(is_low());
        set("BAT0", &[("status", "Charging")]);
        assert!(!is_low());
        set("BAT0", &[("status", "Discharging"), ("capacity", "80")]);
        assert!(!is_low());
        set("ups", &[("type", "UPS")]);
        set("ups", &low);
        assert!(is_low());
    }
}
