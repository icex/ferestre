//! The in-game bar's frame counter: the launcher's and the reader's half.
//!
//! The other half is a small Vulkan layer, `native/bar-layer/frames_layer.c`,
//! that writes the time of every successful present into the `frames` file of
//! the launch's private directory. It runs in the game's process on the Linux
//! side, so it sees DirectX (through DXVK and vkd3d-proton) and Vulkan games,
//! and never OpenGL ones.
//!
//! A launcher that wants the counter:
//!
//! 1. calls [`create`] in the launch's directory, before starting the game;
//! 2. applies [`layer_environment`] on top of the finished
//!    [`crate::launch::Plan`], together with [`BAR_DIR_ENV`];
//! 3. does neither for a game with anti-cheat, see [`allowed`].
//!
//! The file must never be truncated or shortened while a game may have it
//! mapped: the next frame would then kill the game with SIGBUS. Deleting it
//! is fine.

use crate::anticheat;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The launch's private directory, shared by every part of the bar.
pub const BAR_DIR_ENV: &str = "FERESTRE_BAR_DIR";
/// Set to `1`, it makes the Vulkan loader load the layer. Separate from
/// [`BAR_DIR_ENV`] because the loader compares with a fixed value, and
/// because a game can have the bar without the layer.
pub const LAYER_ENV: &str = "FERESTRE_BAR_FRAMES";
/// The file's name in the launch's directory.
pub const FILE: &str = "frames";

const SIZE: usize = 4096;
const MAGIC: &[u8; 4] = b"FBFR";
const VERSION: u32 = 1;
const RING: usize = 256;
const RING_AT: usize = 64;

/// No frame for this long, and there is no current rate to show: the game is
/// loading, minimised, stuck or gone.
pub const STALE_AFTER: Duration = Duration::from_secs(2);
/// The rate is that of the last second, or of the last two frames when they
/// are further apart.
const WINDOW: Duration = Duration::from_secs(1);

/// Make an empty file for a launch, readable by this user only. It appears
/// under its name complete, so the layer never sees half of it.
pub fn create(bar_dir: &Path) -> std::io::Result<PathBuf> {
    let path = bar_dir.join(FILE);
    let part = bar_dir.join(format!(".{FILE}.{}", std::process::id()));
    let mut bytes = vec![0u8; SIZE];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut file| file.write_all(&bytes))
        .and_then(|()| std::fs::rename(&part, &path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    Ok(path)
}

/// How many folders down [`allowed`] looks for an anti-cheat. `executable` may
/// only start the game, which then has the layer too: Unreal games are in
/// `Game/Binaries/WinGDK`, with their anti-cheat beside them.
const LEVELS: u32 = 4;

/// Whether the layer may be loaded into the game in `game_dir`, started
/// through `executable` (as [`anticheat::detect`] takes them).
///
/// Never, for now, into a game with anti-cheat. The layer is an extra library
/// in the game's process that sits between it and the graphics driver, which
/// is what a cheat's overlay looks like too. No anti-cheat has been tested
/// with it, and the risk is the player's account. So any one sign is enough:
/// an anti-cheat's files, an executable named as an anti-cheat's launcher, or
/// a recipe that asks for an anti-cheat library. `requested` gives a variable
/// as the recipe or the player set it, before the launch replaces or drops it.
///
/// Not being able to look is a no as well.
pub fn allowed(
    game_dir: &Path,
    executable: &str,
    requested: impl Fn(&str) -> Option<String>,
) -> bool {
    let relative = executable.replace('\\', "/");
    let beside = Path::new(&relative).parent().map(|dir| game_dir.join(dir));
    let readable = |dir: &Path| {
        std::fs::read_dir(dir).is_ok_and(|mut entries| entries.all(|entry| entry.is_ok()))
    };
    beside.is_some_and(|dir| readable(&dir))
        && anticheat::detect(game_dir, executable).is_empty()
        && anticheat::is_within(game_dir, LEVELS).is_ok_and(|found| !found)
        && !anticheat::ALL
            .iter()
            .any(|runtime| anticheat::needed(runtime, game_dir, executable))
        && requested(anticheat::LIBRARY_ENV).is_none_or(|value| value.is_empty())
}

/// The variables that make the Vulkan loader find and load the layer
/// installed in `layer_dir` (the `OUT` of `native/bar-layer/build.sh`).
///
/// `current` gives a variable's value as the game would otherwise get it:
/// from the plan, else from the inherited environment unless the plan unsets
/// it. Apply the result last. `None` when the directory cannot be named in a
/// search path.
///
/// None of the variables a launch strips ([`crate::launch::STEAM_ENVIRONMENT`])
/// is used: those are for explicit layers. This is an implicit layer, found
/// through `XDG_DATA_DIRS`, which every version of the loader searches;
/// `VK_ADD_IMPLICIT_LAYER_PATH` would do the same but only recent loaders
/// know it. The directory goes last and holds nothing else, so the system's
/// and the player's own layers are found as before, in the same order, and
/// data files of other programs are not affected. A player who set
/// `VK_IMPLICIT_LAYER_PATH` replaced that search, so the directory joins it.
/// A player's `VK_LOADER_LAYERS_DISABLE` is respected: if it covers this
/// layer, there is no frame counter.
pub fn layer_environment(
    layer_dir: &Path,
    current: impl Fn(&str) -> Option<String>,
) -> Option<Vec<(String, String)>> {
    let dir = layer_dir.to_str()?;
    if !dir.starts_with('/') || dir.contains(':') {
        return None;
    }
    let mut env = vec![(LAYER_ENV.to_string(), "1".to_string())];
    let set = |name: &str| current(name).filter(|value| !value.is_empty());
    let data = set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    env.push(("XDG_DATA_DIRS".into(), format!("{data}:{dir}/share")));
    if let Some(paths) = set("VK_IMPLICIT_LAYER_PATH") {
        env.push((
            "VK_IMPLICIT_LAYER_PATH".into(),
            format!("{paths}:{dir}/share/vulkan/implicit_layer.d"),
        ));
    }
    Some(env)
}

/// What the file says now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading {
    /// Nothing to measure yet: no frame, or only the first one of a process
    /// that has just taken over.
    Waiting,
    Live(Stats),
    /// Frames came, and stopped at least [`STALE_AFTER`] ago.
    Stale {
        pid: u32,
        idle: Duration,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    /// The process presenting. The bar can check that it belongs to the
    /// launch it shows.
    pub pid: u32,
    /// Frames counted since the launch, over every process that was followed.
    pub total: u64,
    /// Over the last second.
    pub fps: f64,
    /// Average time between frames, over the last second.
    pub frame_time: Duration,
    /// Average time of the slowest 1% of the frames still in the file (up to
    /// 255), rounded up to a whole frame.
    pub low_frame_time: Duration,
}

impl Stats {
    /// The slowest 1% as a rate: "1% low".
    pub fn low_fps(&self) -> f64 {
        1.0 / self.low_frame_time.as_secs_f64()
    }
}

/// Reads one launch's file. It never writes, and copies the file instead of
/// mapping it, so nothing a game does to it can hurt the reader.
#[derive(Debug)]
pub struct Reader {
    file: File,
}

impl Reader {
    pub fn open(bar_dir: &Path) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(bar_dir.join(FILE))?;
        let reader = Reader { file };
        reader.snapshot()?;
        Ok(reader)
    }

    /// The state now.
    pub fn read(&self) -> std::io::Result<Reading> {
        // The time is taken after the copy, so no frame is in the future.
        let snapshot = self.snapshot()?;
        Ok(snapshot.reading(monotonic_now()))
    }

    /// A copy during which no frame came. A game would have to present
    /// faster than the copy, every time, to use up the attempts; the last
    /// copy is then used, and is at worst wrong by a frame.
    /// All the pictures of the process that draws now, however long ago.
    pub fn total(&self) -> std::io::Result<u64> {
        Ok(self.snapshot()?.total)
    }

    fn snapshot(&self) -> std::io::Result<Snapshot> {
        let mut latest = self.copy()?;
        for _ in 0..4 {
            let again = self.copy()?;
            if again == latest {
                break;
            }
            latest = again;
        }
        Ok(latest)
    }

    fn copy(&self) -> std::io::Result<Snapshot> {
        let mut bytes = [0u8; SIZE];
        self.file.read_exact_at(&mut bytes, 0)?;
        Snapshot::parse(&bytes).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "not a frame counter file")
        })
    }
}

/// Now, on the clock the layer uses.
pub fn monotonic_now() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid timespec to write to.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    pid: u32,
    total: u64,
    /// Present times in nanoseconds, oldest first, all from `pid`.
    times: Vec<u64>,
}

impl Snapshot {
    fn parse(bytes: &[u8; SIZE]) -> Option<Self> {
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        if &bytes[..4] != MAGIC || u32_at(4) != VERSION {
            return None;
        }
        let total = u64_at(8);
        // Back from the newest frame. A process that takes over empties the
        // ring, so a zero is where its frames begin. Times never go backwards
        // either: a slot that says so was half written, or is damaged.
        let mut times: Vec<u64> = Vec::with_capacity(RING);
        for back in 1..=total.min(RING as u64) {
            let slot = ((total - back) % RING as u64) as usize;
            let time = u64_at(RING_AT + slot * 8);
            if time == 0 || times.last().is_some_and(|newer| time > *newer) {
                break;
            }
            times.push(time);
        }
        times.reverse();
        Some(Snapshot {
            pid: u32_at(16),
            total,
            times,
        })
    }

    fn reading(&self, now: Duration) -> Reading {
        let Some(&last) = self.times.last() else {
            return Reading::Waiting;
        };
        let idle = now.saturating_sub(Duration::from_nanos(last));
        if idle >= STALE_AFTER {
            return Reading::Stale {
                pid: self.pid,
                idle,
            };
        }
        // A pause long enough to be called stale, such as a loading screen,
        // is not a slow frame. Measure from its end.
        let pause = STALE_AFTER.as_nanos() as u64;
        let start = self
            .times
            .windows(2)
            .rposition(|pair| pair[1] - pair[0] >= pause)
            .map_or(0, |index| index + 1);
        let times = &self.times[start..];
        if times.len() < 2 || times[0] == last {
            return Reading::Waiting;
        }

        let window = WINDOW.as_nanos() as u64;
        let recent = times
            .iter()
            .position(|time| last - time <= window)
            .unwrap_or(0)
            .min(times.len() - 2);
        let frames = (times.len() - 1 - recent) as f64;
        // Two frames in the same nanosecond do not happen; a damaged file
        // must still not divide by zero.
        let average = ((last - times[recent]) as f64 / frames).max(1.0);

        let mut intervals: Vec<u64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        intervals.sort_unstable_by(|a, b| b.cmp(a));
        let slowest = &intervals[..intervals.len().div_ceil(100)];
        let low = slowest.iter().sum::<u64>() / slowest.len() as u64;

        Reading::Live(Stats {
            pid: self.pid,
            total: self.total,
            fps: 1e9 / average,
            frame_time: Duration::from_nanos(average.round() as u64),
            low_frame_time: Duration::from_nanos(low.max(1)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const MS: u64 = 1_000_000;

    /// The file as the layer leaves it after presenting at `times`.
    fn file(pid: u32, before: u64, times: &[u64]) -> [u8; SIZE] {
        let mut bytes = [0u8; SIZE];
        bytes[..4].copy_from_slice(MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        let total = before + times.len() as u64;
        bytes[8..16].copy_from_slice(&total.to_le_bytes());
        bytes[16..20].copy_from_slice(&pid.to_le_bytes());
        bytes[20..24].copy_from_slice(&((total % 256) as u32).to_le_bytes());
        for (index, time) in times.iter().enumerate() {
            let at = RING_AT + ((before as usize + index) % RING) * 8;
            bytes[at..at + 8].copy_from_slice(&time.to_le_bytes());
        }
        bytes
    }

    fn read(bytes: &[u8; SIZE], now: u64) -> Reading {
        Snapshot::parse(bytes)
            .unwrap()
            .reading(Duration::from_nanos(now))
    }

    fn live(bytes: &[u8; SIZE], now: u64) -> Stats {
        match read(bytes, now) {
            Reading::Live(stats) => stats,
            other => panic!("not live: {other:?}"),
        }
    }

    fn every(interval: u64, count: u64) -> Vec<u64> {
        (0..count).map(|n| 5_000 * MS + n * interval).collect()
    }

    #[test]
    fn a_steady_rate_reads_as_that_rate() {
        for (interval, fps) in [(20 * MS, 50.0), (10 * MS, 100.0), (MS, 1000.0)] {
            // More frames than the ring holds, so it has wrapped.
            let times = every(interval, 700);
            let stats = live(&file(42, 0, &times), times[699] + MS);
            assert!((stats.fps - fps).abs() < 0.01, "{stats:?}");
            assert_eq!(stats.frame_time, Duration::from_nanos(interval));
            assert_eq!(stats.low_frame_time, Duration::from_nanos(interval));
            assert!((stats.low_fps() - fps).abs() < 0.01);
            assert_eq!((stats.pid, stats.total), (42, 700));
        }
    }

    #[test]
    fn the_rate_is_the_last_seconds_and_the_low_covers_the_whole_file() {
        // 100 frames at 20 ms, one of 100 ms, then two seconds at 10 ms.
        let mut times = every(20 * MS, 100);
        times.push(times[99] + 100 * MS);
        for _ in 0..150 {
            times.push(times.last().unwrap() + 10 * MS);
        }
        let stats = live(&file(1, 0, &times), *times.last().unwrap());
        assert!((stats.fps - 100.0).abs() < 0.01, "{stats:?}");
        // 250 intervals: the slowest 1% is three, 100, 20 and 20 ms.
        assert_eq!(stats.low_frame_time, Duration::from_nanos(140 * MS / 3));
    }

    #[test]
    fn a_rate_below_one_a_second_is_the_last_two_frames() {
        let times = every(1_500 * MS, 4);
        let stats = live(&file(1, 0, &times), times[3] + MS);
        assert!((stats.fps - 1.0 / 1.5).abs() < 0.001, "{stats:?}");
    }

    #[test]
    fn silence_is_stale_and_not_a_frozen_rate() {
        let times = every(10 * MS, 50);
        let last = times[49];
        let bytes = file(7, 0, &times);
        assert!(matches!(read(&bytes, last + 1_999 * MS), Reading::Live(_)));
        assert_eq!(
            read(&bytes, last + 2_000 * MS),
            Reading::Stale {
                pid: 7,
                idle: Duration::from_secs(2)
            }
        );
    }

    #[test]
    fn nothing_is_shown_before_there_are_two_frames() {
        assert_eq!(read(&file(0, 0, &[]), 9_000 * MS), Reading::Waiting);
        let one = every(MS, 1);
        assert_eq!(read(&file(1, 0, &one), one[0]), Reading::Waiting);
    }

    #[test]
    fn a_new_process_is_measured_by_its_own_frames_only() {
        // The layer empties the ring when another process takes over; the
        // total and the slots go on from where they were.
        let times = every(10 * MS, 20);
        let stats = live(&file(99, 1_000, &times), times[19]);
        assert_eq!((stats.pid, stats.total), (99, 1_020));
        assert!((stats.fps - 100.0).abs() < 0.01);
        assert_eq!(stats.low_frame_time, Duration::from_millis(10));
        // Its first frame alone gives no rate.
        let first = file(99, 1_000, &times[..1]);
        assert_eq!(read(&first, times[0]), Reading::Waiting);
    }

    #[test]
    fn a_loading_screen_is_not_a_slow_frame() {
        let mut times = every(10 * MS, 50);
        let resumed = times[49] + 8_000 * MS;
        times.extend((0..30).map(|n| resumed + n * 20 * MS));
        let stats = live(&file(1, 0, &times), *times.last().unwrap());
        assert_eq!(stats.low_frame_time, Duration::from_millis(20));
        assert!((stats.fps - 50.0).abs() < 0.01);
    }

    #[test]
    fn damaged_contents_never_panic() {
        assert!(Snapshot::parse(&[0u8; SIZE]).is_none());
        let mut newer = file(1, 0, &every(MS, 5));
        newer[4] = 2;
        assert!(Snapshot::parse(&newer).is_none());

        // A slot from the future of the ones after it ends the history there.
        let mut times = every(10 * MS, 10);
        times[4] = u64::MAX;
        let stats = live(&file(1, 0, &times), times[9]);
        assert_eq!(stats.low_frame_time, Duration::from_millis(10));

        let same = [5 * MS; 10];
        assert_eq!(read(&file(1, 0, &same), 5 * MS), Reading::Waiting);
        let mut noise = [0xffu8; SIZE];
        noise[..4].copy_from_slice(MAGIC);
        noise[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(read(&noise, 0), Reading::Waiting);
    }

    #[test]
    fn the_created_file_is_private_valid_and_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = create(dir.path()).unwrap();
        assert_eq!(path, dir.path().join("frames"));
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(meta.len(), 4096);
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"FBFR\x01\0\0\0");
        assert!(bytes[8..].iter().all(|byte| *byte == 0));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        let reader = Reader::open(dir.path()).unwrap();
        assert_eq!(reader.read().unwrap(), Reading::Waiting);
    }

    #[test]
    fn a_missing_short_or_linked_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Reader::open(dir.path()).is_err());
        std::fs::write(dir.path().join(FILE), b"FBFR\x01\0\0\0").unwrap();
        assert!(Reader::open(dir.path()).is_err());

        let real = tempfile::tempdir().unwrap();
        let target = create(real.path()).unwrap();
        std::fs::remove_file(dir.path().join(FILE)).unwrap();
        std::os::unix::fs::symlink(target, dir.path().join(FILE)).unwrap();
        assert!(Reader::open(dir.path()).is_err());
    }

    fn environment(set: &[(&str, &str)]) -> Vec<(String, String)> {
        layer_environment(Path::new("/opt/bar"), |name| {
            set.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
        .unwrap()
    }

    fn value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
        env.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn the_layer_is_added_after_everything_the_loader_searches() {
        let env = environment(&[]);
        assert_eq!(value(&env, "FERESTRE_BAR_FRAMES"), Some("1"));
        // Unset means the loader's default, which has to be spelled out.
        assert_eq!(
            value(&env, "XDG_DATA_DIRS"),
            Some("/usr/local/share:/usr/share:/opt/bar/share")
        );
        assert_eq!(value(&env, "VK_IMPLICIT_LAYER_PATH"), None);

        let env = environment(&[
            ("XDG_DATA_DIRS", "/var/lib/flatpak/exports/share:/usr/share"),
            ("VK_IMPLICIT_LAYER_PATH", "/home/player/layers"),
        ]);
        assert_eq!(
            value(&env, "XDG_DATA_DIRS"),
            Some("/var/lib/flatpak/exports/share:/usr/share:/opt/bar/share")
        );
        assert_eq!(
            value(&env, "VK_IMPLICIT_LAYER_PATH"),
            Some("/home/player/layers:/opt/bar/share/vulkan/implicit_layer.d")
        );
    }

    #[test]
    fn the_layer_does_not_use_a_variable_that_launches_strip() {
        let env = environment(&[("VK_IMPLICIT_LAYER_PATH", "/x")]);
        for (name, _) in &env {
            assert!(
                !crate::launch::STEAM_ENVIRONMENT.contains(&name.as_str()),
                "{name} is stripped from a launch"
            );
        }
    }

    #[test]
    fn a_directory_that_cannot_be_in_a_search_path_gives_no_layer() {
        for dir in ["relative/bar", "/opt/a:b"] {
            assert_eq!(layer_environment(Path::new(dir), |_| None), None);
        }
    }

    #[test]
    fn the_manifests_answer_to_the_variable_the_launcher_sets() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../native/bar-layer/share/vulkan/implicit_layer.d");
        if !dir.is_dir() {
            return; // packaged crate without the repository around it
        }
        for bits in ["64", "32"] {
            let text =
                std::fs::read_to_string(dir.join(format!("ferestre_frames_{bits}.json"))).unwrap();
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            let layer = &json["layer"];
            assert_eq!(layer["enable_environment"][LAYER_ENV], "1");
            assert_eq!(layer["library_arch"], bits);
            assert_eq!(
                layer["library_path"],
                format!("../../../lib{bits}/libferestre_frames.so")
            );
        }
    }

    #[test]
    fn a_game_with_any_anti_cheat_gets_no_layer() {
        let game = tempfile::tempdir().unwrap();
        let bin = game.path().join("bin/x64");
        std::fs::create_dir_all(&bin).unwrap();
        let allowed = |executable: &str| allowed(game.path(), executable, |_| None);
        assert!(allowed("game.exe"));
        assert!(allowed(r"bin\x64\game.exe"));
        // In the game's folder, then only beside one of the two.
        std::fs::create_dir(game.path().join("EasyAntiCheat")).unwrap();
        assert!(!allowed("game.exe"));
        std::fs::remove_dir(game.path().join("EasyAntiCheat")).unwrap();
        std::fs::write(bin.join("BEService_x64.exe"), b"").unwrap();
        assert!(!allowed("game.exe"));
        assert!(!allowed(r"bin\x64\game.exe"));
    }

    #[test]
    fn a_game_that_another_program_starts_is_looked_at_too() {
        let game = tempfile::tempdir().unwrap();
        let bin = game.path().join("Game/Binaries/WinGDK");
        std::fs::create_dir_all(&bin).unwrap();
        // A link that leads back up does not keep it looking for ever.
        std::os::unix::fs::symlink(game.path(), bin.join("up")).unwrap();
        assert!(allowed(game.path(), "Game.exe", |_| None));
        std::fs::create_dir(bin.join("EasyAntiCheat")).unwrap();
        assert!(!allowed(game.path(), "Game.exe", |_| None));
    }

    #[test]
    fn an_anti_cheat_launcher_gets_no_layer_wherever_its_files_are() {
        let game = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(game.path().join("bin/x64/BattlEye")).unwrap();
        std::fs::create_dir_all(game.path().join("Win")).unwrap();
        for executable in [
            "Crossout_BE.exe",
            r"Win\Gears5_EAC.exe",
            "EasyAntiCheat_launcher.exe",
            "start_protected_game.exe",
        ] {
            assert!(!allowed(game.path(), executable, |_| None), "{executable}");
        }
    }

    #[test]
    fn a_recipe_that_asks_for_an_anti_cheat_library_gets_no_layer() {
        let game = tempfile::tempdir().unwrap();
        let with = |value: &str| {
            allowed(game.path(), "game.exe", |name| {
                (name == "FERESTRE_EAC_LINUX_LIBRARY").then(|| value.to_string())
            })
        };
        assert!(!with("pinned"));
        assert!(!with("/home/player/easyanticheat_x64.so"));
        // "Not needed" in the launch options.
        assert!(with(""));
    }

    #[test]
    fn a_folder_that_cannot_be_read_gets_no_layer() {
        let game = tempfile::tempdir().unwrap();
        assert!(!allowed(&game.path().join("gone"), "game.exe", |_| None));
        assert!(!allowed(game.path(), r"gone\game.exe", |_| None));
        std::fs::write(game.path().join("file"), b"").unwrap();
        assert!(!allowed(game.path(), r"file\game.exe", |_| None));
    }
}
