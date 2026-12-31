//! Each part on made-up folders. `model` tests them together.

use super::backup::{Backups, Content, Note, Why};
use super::decide::{decide, Agreed, Decision, Facts, Here, There};
use super::identity::{family, leaf_name, parse_xuid, Config, LeftOut, Saves};
use super::state::*;
use super::wgs::{self, Guid, Local, Placing};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PLAYER: &str = "22222222222222222222222222222222";
const SCID: &str = "00000000-0000-0000-0000-00004d5e6f70";

/// Saves with their parts: `[("slot", [("part", b"content")])]`.
pub(super) type Made<'a> = &'a [(&'a str, &'a [(&'a str, &'a [u8])])];

/// A state, with its contents as files in `dir`.
pub(super) fn made(dir: &Path, saves: Made) -> Content {
    std::fs::create_dir_all(dir).unwrap();
    let mut files = BTreeMap::new();
    let containers = saves.iter().enumerate().map(|(at, (name, parts))| {
        let blobs: Vec<Blob> = parts
            .iter()
            .map(|(name, bytes)| {
                let sha256 = wgs::sha256(bytes);
                let file = dir.join(&sha256);
                std::fs::write(&file, bytes).unwrap();
                files.insert(sha256.clone(), file);
                Blob {
                    name: name.to_string(),
                    atom: Some(Guid::random().unwrap().to_string()),
                    size: bytes.len() as u64,
                    sha256,
                }
            })
            .collect();
        Container {
            name: name.to_string(),
            display_name: format!("The {name}"),
            etag: format!("\"{at}\""),
            time: 133_700_000_000_000_000 + at as u64,
            size: blobs.iter().map(|blob| blob.size).sum(),
            blobs,
        }
    });
    let state = State::new(containers.collect());
    Content { state, files }
}

/// Write it to a folder as a download does.
fn put(leaf: &Path, content: &Content) {
    let here = wgs::read(leaf).unwrap();
    let placing = Placing::plan(leaf, here.whole(), &content.state, "Name_x!Game", 5).unwrap();
    placing.write(&|hash| content.file(hash)).unwrap();
    placing.commit().unwrap();
}

fn all_files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.path().is_dir() {
            true => found.extend(all_files(&entry.path())),
            false => {
                found.insert(entry.path(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    found
}

const TWO: Made = &[
    ("slot1", &[("data", b"one"), ("thumb", b"")]),
    ("folder/slot2", &[("data", b"two")]),
];

#[test]
fn guids_are_read_and_written_in_every_form() {
    let text = "01020304-0506-0708-090A-0B0C0D0E0F10";
    let guid = Guid::parse(text).unwrap();
    assert_eq!(guid.to_string(), text);
    assert_eq!(guid.plain(), "0102030405060708090A0B0C0D0E0F10");
    assert_eq!(
        Guid::parse(&format!("{{{}}}", text.to_lowercase())),
        Some(guid)
    );
    for bad in [
        "",
        "0102",
        &text[1..],
        &text.replace('1', "g"),
        "0102030405060708090A0B0C0D0E0F1",
    ] {
        assert_eq!(Guid::parse(bad), None, "{bad}");
    }
}

/// Written by hand from the description of the format, so that reader and
/// writer cannot agree on the same mistake.
#[test]
fn a_folder_that_was_made_by_hand_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let text = |text: &str| {
        let mut out = (text.len() as u32).to_le_bytes().to_vec();
        out.extend(text.bytes().flat_map(|c| [c, 0]));
        out
    };
    // 01020304-0506-0708-090A-0B0C0D0E0F10 on the disk.
    let guid = [4, 3, 2, 1, 6, 5, 8, 7, 9, 10, 11, 12, 13, 14, 15, 16];
    let mut index = [14u32.to_le_bytes(), 1u32.to_le_bytes(), [0; 4]].concat();
    index.extend(text("Name_8wekyb3d8bbwe!Game"));
    index.extend(133_700_000_000_000_000u64.to_le_bytes());
    index.extend(3u32.to_le_bytes());
    index.extend(text("an-id"));
    index.extend((256u64 << 20).to_le_bytes());
    for it in [
        text("slot"),
        text("Slot 1"),
        text("\"0x1\""),
        vec![7],
        vec![1, 0, 0, 0],
    ] {
        index.extend(it);
    }
    index.extend(guid);
    index.extend(133_700_000_000_000_001u64.to_le_bytes());
    index.extend([0; 8]);
    index.extend(4u64.to_le_bytes());
    let mut manifest = [4u32.to_le_bytes(), 1u32.to_le_bytes()].concat();
    let mut name: Vec<u8> = "data".bytes().flat_map(|c| [c, 0]).collect();
    name.resize(128, 0);
    manifest.extend(name);
    manifest.extend(guid);
    manifest.extend(guid);
    // In the lower case of somebody's copy.
    let folder = dir.path().join("0102030405060708090a0b0c0d0e0f10");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(dir.path().join("Containers.Index"), index).unwrap();
    std::fs::write(folder.join("container.7"), manifest).unwrap();
    std::fs::write(folder.join("0102030405060708090A0B0C0D0E0F10"), "save").unwrap();

    let here = wgs::read(dir.path()).unwrap();
    let whole = here.whole().unwrap();
    assert_eq!(whole.index.id, "an-id");
    let slot = &whole.state.containers[0];
    assert_eq!(
        (slot.name.as_str(), slot.display_name.as_str()),
        ("slot", "Slot 1")
    );
    assert_eq!(
        (slot.etag.as_str(), slot.time),
        ("\"0x1\"", 133_700_000_000_000_001)
    );
    assert_eq!(slot.blobs[0].sha256, wgs::sha256(b"save"));
    assert_eq!((slot.size, slot.blobs[0].size), (4, 4));

    // And a new save goes into the folders that are there.
    let content = made(&dir.path().join("new"), &[("slot", &[("data", b"later")])]);
    put(dir.path(), &content);
    let here = wgs::read(dir.path()).unwrap();
    assert_eq!(here.whole().unwrap().state.digest(), content.state.digest());
    assert!(folder.join("container.8").exists());
    assert!(!dir.path().join("containers.index").exists());
}

#[test]
fn what_is_written_reads_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    assert!(matches!(wgs::read(&leaf).unwrap(), Local::Absent));
    let first = made(&dir.path().join("a"), TWO);
    put(&leaf, &first);
    let here = wgs::read(&leaf).unwrap();
    let whole = here.whole().unwrap();
    assert_eq!(whole.state.digest(), first.state.digest());
    assert_eq!(
        whole.state.get("slot1").unwrap().etag,
        first.state.get("slot1").unwrap().etag
    );
    let before = all_files(&leaf);

    // One changes, one goes, one comes; the index keeps its ID.
    let second = made(
        &dir.path().join("b"),
        &[
            ("slot1", &[("data", b"new"), ("thumb", b"")]),
            ("slot3", &[]),
        ],
    );
    let id = whole.index.id.clone();
    put(&leaf, &second);
    for (path, bytes) in &before {
        // Until the sweep nothing of the old state is lost.
        let is_index = path.ends_with(wgs::INDEX);
        assert!(is_index || std::fs::read(path).unwrap() == *bytes);
    }
    wgs::sweep(&leaf, false).unwrap();
    let here = wgs::read(&leaf).unwrap();
    let whole = here.whole().unwrap();
    assert_eq!(whole.state.digest(), second.state.digest());
    assert_eq!(whole.index.id, id);
    // The index, two manifests and two parts.
    assert_eq!(all_files(&leaf).len(), 5);
}

#[test]
fn a_save_that_does_not_change_keeps_its_files_and_entry() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    put(&leaf, &made(&dir.path().join("a"), TWO));
    let before = all_files(&leaf);
    let mut same = made(&dir.path().join("b"), TWO);
    same.state.containers[0].etag = "\"other\"".into();
    put(&leaf, &same);
    let after = all_files(&leaf);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    let changed = before
        .iter()
        .filter(|(path, bytes)| after[*path] != **bytes);
    // Only the time in the index.
    assert!(changed.clone().count() <= 1);
    assert!(changed
        .into_iter()
        .all(|(path, _)| path.ends_with(wgs::INDEX)));
}

#[test]
fn the_number_of_a_manifest_starts_again_after_255() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    for at in 0..=256u32 {
        let bytes = at.to_le_bytes();
        let content = made(&dir.path().join("new"), &[("slot", &[("data", &bytes)])]);
        put(&leaf, &content);
        let here = wgs::read(&leaf).unwrap();
        assert_eq!(
            here.whole().unwrap().state.digest(),
            content.state.digest(),
            "{at}"
        );
    }
}

#[test]
fn a_folder_that_is_cut_anywhere_is_never_whole_and_never_changed() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    put(&leaf, &made(&dir.path().join("a"), TWO));
    let files = all_files(&leaf);
    for (path, bytes) in &files {
        for length in 0..bytes.len() {
            std::fs::write(path, &bytes[..length]).unwrap();
            let before = all_files(&leaf);
            let read = wgs::read(&leaf).unwrap();
            assert!(
                matches!(read, Local::Damaged { .. }),
                "{path:?} {length} {read:?}"
            );
            assert_eq!(all_files(&leaf), before);
        }
        // One byte too many is as wrong.
        std::fs::write(path, [bytes.as_slice(), &[0]].concat()).unwrap();
        assert!(
            matches!(wgs::read(&leaf).unwrap(), Local::Damaged { .. }),
            "{path:?}"
        );
        std::fs::remove_file(path).unwrap();
        assert!(
            matches!(wgs::read(&leaf).unwrap(), Local::Damaged { .. }),
            "{path:?}"
        );
        std::fs::write(path, bytes).unwrap();
    }
    assert!(wgs::read(&leaf).unwrap().whole().is_some());
}

#[test]
fn odd_numbers_and_versions_are_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    put(&leaf, &made(&dir.path().join("a"), TWO));
    let files = all_files(&leaf);
    let with = |path: &Path, at: usize, new: &[u8]| {
        let mut bytes = files[path].clone();
        bytes[at..at + new.len()].copy_from_slice(new);
        std::fs::write(path, bytes).unwrap();
        let read = wgs::read(&leaf).unwrap();
        std::fs::write(path, &files[path]).unwrap();
        read
    };
    let index = leaf.join(wgs::INDEX);
    let manifests = files
        .keys()
        .filter(|path| path.to_string_lossy().contains("/container."));
    let manifest = manifests.into_iter().next().unwrap();
    for (path, version) in [(&index, 14u32), (manifest, 4)] {
        for other in [version - 1, version + 1] {
            let read = with(path, 0, &other.to_le_bytes());
            assert!(matches!(read, Local::UnknownVersion), "{path:?} {other}");
        }
        for count in [0, u32::MAX, u32::MAX / 160] {
            let read = with(path, 4, &count.to_le_bytes());
            assert!(matches!(read, Local::Damaged { .. }), "{path:?} {count}");
        }
    }
    // The length of the first text.
    for length in [u32::MAX, 1 << 31, 1 << 20] {
        let read = with(&index, 8, &length.to_le_bytes());
        assert!(matches!(read, Local::Damaged { .. }), "{length}");
    }
    // The second GUID of a part is another one: a change of Windows.
    let read = with(manifest, 8 + 128 + 16, &[1; 16]);
    assert!(matches!(read, Local::Unsure { .. }));
}

#[test]
fn folders_without_an_index_are_no_empty_folder() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    std::fs::create_dir_all(leaf.join("files")).unwrap();
    assert!(matches!(wgs::read(&leaf).unwrap(), Local::Absent));
    put(&leaf, &made(&dir.path().join("a"), TWO));
    std::fs::remove_file(leaf.join(wgs::INDEX)).unwrap();
    assert!(matches!(wgs::read(&leaf).unwrap(), Local::Damaged { .. }));
}

#[test]
fn a_link_is_not_followed_out_of_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    let content = made(&dir.path().join("a"), &[("slot", &[("data", b"one")])]);
    put(&leaf, &content);
    let files = all_files(&leaf);
    let part = files.iter().find(|(_, bytes)| *bytes == b"one").unwrap().0;
    std::fs::remove_file(part).unwrap();
    std::os::unix::fs::symlink(&content.files[&wgs::sha256(b"one")], part).unwrap();
    assert!(matches!(wgs::read(&leaf).unwrap(), Local::Damaged { .. }));
}

/// `tools/wgs_dump.py` shares no code with the writer.
#[test]
fn the_other_reader_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("leaf");
    put(&leaf, &made(&dir.path().join("a"), TWO));
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/wgs_dump.py");
    let output = std::process::Command::new("python3")
        .arg(tool)
        .arg(&leaf)
        .output();
    let output = output.expect("python3 is needed");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success() && !text.contains("!!"), "{text}");
    for part in [
        "container 'slot1' display='The slot1'",
        "container 'folder/slot2'",
        "blob 'thumb'",
        "total 6 bytes in 2 containers",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn the_digest_is_the_one_of_the_design() {
    // Computed apart, in Python, from the description.
    let state = State::new(vec![Container {
        name: "slot".into(),
        display_name: "Slot 1".into(),
        etag: "x".into(),
        time: 9,
        size: 4,
        blobs: vec![Blob {
            name: "data".into(),
            atom: None,
            size: 4,
            sha256: wgs::sha256(b"save"),
        }],
    }]);
    assert_eq!(
        State::default().digest(),
        "f08bb2c960c1b3a3985b7101542aa45ec0a15f712dc4f407c254e8d3cdbb8298"
    );
    assert_eq!(
        state.digest(),
        "7589d279bd941e8f996e54c71f6ff2443efb670e1e728d9a71c6e90653dfb668"
    );
    let mut other = state.clone();
    other.containers[0].etag = "y".into();
    other.containers[0].time = 1;
    other.containers[0].blobs[0].atom = Some("z".into());
    assert_eq!(state.digest(), other.digest());
    other.containers[0].blobs[0].name = "date".into();
    assert_ne!(state.digest(), other.digest());
}

#[test]
fn names_that_a_folder_or_the_cloud_cannot_hold_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let long = "x".repeat(257);
    let part = "x".repeat(64);
    let bad: &[Made] = &[
        &[("", &[])],
        &[("../a", &[])],
        &[("a//b", &[])],
        &[("a\\b", &[])],
        &[("a\nb", &[])],
        &[(&long, &[])],
        &[("a", &[]), ("A", &[])],
        &[("a", &[("", b"")])],
        &[("a", &[(&part, b"")])],
        &[("a", &[("x", b""), ("X", b"")])],
    ];
    for saves in bad {
        assert!(made(dir.path(), saves).state.check().is_err(), "{saves:?}");
    }
    made(dir.path(), &[("a/b c", &[(&part[1..], b"")]), ("Ä", &[])])
        .state
        .check()
        .unwrap();
}

#[test]
fn a_family_has_the_name_that_windows_gives_it() {
    let microsoft =
        "CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US";
    assert_eq!(family("Name", microsoft), "Name_8wekyb3d8bbwe");
}

const CONFIG: &str = r#"<?xml version="1.0"?>
<!-- <Identity Name="Wrong" Publisher="CN=Wrong"/> <SCID>1</SCID> -->
<Game configVersion="1">
  <Identity Publisher='CN=Tom &amp; Co' Version="1.0.0.0"
            Name="Fixture.Game"/>
  <ExecutableList><Executable Name="Game.exe" Id="Shipping"/></ExecutableList>
  <TitleId>4D5E6F70</TitleId>MORE
</Game>"#;

fn game(dir: &Path, more: &str) -> Config {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("MicrosoftGame.config"),
        CONFIG.replace("MORE", more),
    )
    .unwrap();
    Config::read(dir).unwrap()
}

fn recipe(more: &str) -> crate::recipe::Recipe {
    let text = format!(
        "schema = 1\n[title]\nproduct-id = \"9TESTSAVES00\"\nname = \"T\"\nslug = \"t\"\n[launch]\nexecutable = \"Game.exe\"\n{more}\n[status]\nstate = \"untested\"\nsummary = \"x\"\n"
    );
    toml::from_str(&text).unwrap()
}

#[test]
fn a_config_says_who_the_game_is() {
    let dir = tempfile::tempdir().unwrap();
    let config = game(dir.path(), "");
    assert_eq!(config.family, family("Fixture.Game", "CN=Tom & Co"));
    assert_eq!(config.aumid, format!("{}!Shipping", config.family));
    let find = |config: &Config| {
        Saves::find(config, &recipe(""), dir.path(), &dir.path().join("prefix"))
            .unwrap()
            .scid
    };
    assert_eq!(Some(find(&config)), Guid::parse(SCID));
    let own = "12345678-0000-0000-0000-000000000001";
    let config = game(dir.path(), &format!("<SCID>{own}</SCID>"));
    assert_eq!(Some(find(&config)), Guid::parse(own));
    assert_eq!(Config::read(&dir.path().join("none")), None);
    std::fs::write(dir.path().join("MicrosoftGame.config"), "<Game/>").unwrap();
    assert_eq!(Config::read(dir.path()), None);
}

#[test]
fn a_package_name_that_is_none_names_no_folder() {
    let config = |name: &str| {
        let text = format!("<Game><Identity Name=\"{name}\" Publisher=\"CN=x\"/></Game>");
        Config::parse(&text, Some(0x4d5e6f70))
    };
    assert!(config("Studio.Game-2").is_some());
    for name in [
        "", "..", "...", "../x", "a/b", "a\\b", "a b", "/etc", "a&#47;b",
    ] {
        assert_eq!(config(name), None, "{name:?}");
    }
    assert_eq!(config(&"a".repeat(51)), None);
}

#[test]
fn an_error_does_not_name_the_folder_of_the_saves() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let leaf = file.join("0009A1B2C3D4E5F6_0000000000000000000000004D5E6F70");
    for error in [
        wgs::make_dir(&leaf).unwrap_err(),
        wgs::copy_new(&file, &leaf).unwrap_err(),
    ] {
        assert!(!format!("{error:#}").contains("0009A1B2"), "{error:#}");
    }
}

#[test]
fn a_turn_of_nobody_known_is_not_the_last_ones() {
    let dir = tempfile::tempdir().unwrap();
    let turn = |player: &str| turn(dir.path(), Path::new("/prefix"), player, true);
    let first = turn("a").unwrap();
    assert_eq!(turn("a").unwrap(), first);
    turn(NOBODY).unwrap();
    let second = turn("a").unwrap();
    assert_ne!(first, second);

    // Nor if it cannot be written down.
    let turns = dir.path().join("cloud-saves/turns");
    let file = std::fs::read_dir(&turns).unwrap().next().unwrap();
    let file = file.unwrap().path();
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(turn("b").is_err());
}

fn root(dir: &Path, config: &Config) -> PathBuf {
    let root = "prefix/pfx/drive_c/users/steamuser/AppData/Local/Packages";
    dir.join(root)
        .join(&config.family)
        .join("SystemAppData/wgs")
}

#[test]
fn the_scid_on_the_disk_counts_before_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = game(&dir.path().join("game"), "");
    let root = root(dir.path(), &config);
    let find = || {
        let (game, prefix) = (dir.path().join("game"), dir.path().join("prefix"));
        Saves::find(&config, &recipe(""), &game, &prefix).map(|it| it.scid)
    };
    let add = |scid: &str| {
        let scid = Guid::parse(scid).unwrap();
        std::fs::create_dir_all(root.join(leaf_name(0, scid))).unwrap();
        scid
    };
    let named = add("12345678-0000-0000-0000-000000000001");
    assert_eq!(find(), Ok(named));
    add("12345678-0000-0000-0000-000000000002");
    assert_eq!(find(), Err(LeftOut::Unknown));
    let own = add(SCID);
    assert_eq!(find(), Ok(own));
}

/// The cases of `test_gamesave_user_folder_choice` in tests/xgr_tests.c, and
/// more.
#[test]
fn the_folder_is_the_one_that_the_runtime_takes() {
    let dir = tempfile::tempdir().unwrap();
    let scid = Guid::parse(SCID).unwrap();
    let saves = Saves {
        root: dir.path().into(),
        scid,
        others_stay: false,
    };
    assert_eq!(saves.leaf(None), None);
    let now = SystemTime::now();
    let add = |name: &str, age: Option<Duration>| {
        std::fs::create_dir_all(dir.path().join(name)).unwrap();
        if let Some(age) = age {
            let file = std::fs::File::create(dir.path().join(name).join(wgs::INDEX)).unwrap();
            file.set_modified(now - age).unwrap();
        }
        name.to_string()
    };
    let seconds = Duration::from_secs;
    let older = add(&leaf_name(1, scid), Some(seconds(100)));
    assert_eq!(saves.leaf(None), Some(older.clone()));
    let newer = add(&leaf_name(2, scid), Some(seconds(10)));
    assert_eq!(saves.leaf(None), Some(newer.clone()));
    // The one of the player that was named, however old, but only if it is there.
    assert_eq!(saves.leaf(Some(1)), Some(older));
    assert_eq!(saves.leaf(Some(7)), Some(newer.clone()));
    // Of two that are the same in steps of 100 ns the first by name.
    add(
        &leaf_name(3, scid),
        Some(seconds(10) - Duration::from_nanos(10)),
    );
    add(&leaf_name(0, scid), None);
    add("0000000000000009_1", Some(seconds(0)));
    add(
        &leaf_name(9, Guid::parse(&SCID.replace('7', "8")).unwrap()),
        Some(seconds(0)),
    );
    let found = saves.leaf(None).unwrap();
    assert!([2, 3].map(|xuid| leaf_name(xuid, scid)).contains(&found));
    // The case of a name does not matter.
    let last = add(&leaf_name(0xabc, scid).to_lowercase(), Some(seconds(1)));
    assert_eq!(saves.leaf(None), Some(last.clone()));
    assert_eq!(saves.leaf(Some(0xabc)), Some(last));
}

#[test]
fn an_xuid_is_read_as_the_runtime_reads_it() {
    for (text, xuid) in [
        ("00000000000ABCDE", 0xabcde),
        ("abc", 0xabc),
        ("12x", 0x12),
        ("", 0),
    ] {
        assert_eq!(parse_xuid(text), xuid, "{text}");
    }
}

#[test]
fn games_that_save_in_another_way_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let game_dir = dir.path().join("game");
    let prefix = dir.path().join("prefix");
    let config = game(&game_dir, "");
    let find = |config: &Config, more: &str| {
        Saves::find(config, &recipe(more), &game_dir, &prefix).map(|it| it.others_stay)
    };
    assert_eq!(find(&config, ""), Ok(false));
    assert_eq!(find(&config, "[[saves]]\nkind = \"wgs\""), Ok(false));
    assert_eq!(
        find(&config, "[[saves]]\nkind = \"files\""),
        Err(LeftOut::OtherKind)
    );
    let no_code = game(&game_dir, "<NoCodePCRoot>x</NoCodePCRoot>");
    assert_eq!(find(&no_code, ""), Err(LeftOut::OtherKind));

    // XGameSaveFiles alone, and beside containers.
    let leaf = root(dir.path(), &config).join(leaf_name(0, Guid::parse(SCID).unwrap()));
    std::fs::create_dir_all(leaf.join("files")).unwrap();
    assert_eq!(find(&config, ""), Ok(false));
    std::fs::write(leaf.join("files/save"), "x").unwrap();
    assert_eq!(find(&config, ""), Err(LeftOut::OtherKind));
    std::fs::write(leaf.join(wgs::INDEX), "x").unwrap();
    assert_eq!(find(&config, ""), Ok(true));

    let playfab = leaf.join("../../PFXGameSave");
    std::fs::create_dir(&playfab).unwrap();
    assert_eq!(find(&config, ""), Err(LeftOut::PlayFab));
    std::fs::remove_dir(playfab).unwrap();
    std::fs::create_dir_all(game_dir.join("a/b")).unwrap();
    std::fs::write(game_dir.join("a/b/playfabgamesave.DLL"), "x").unwrap();
    assert_eq!(find(&config, ""), Err(LeftOut::PlayFab));
}

#[test]
fn syncing_is_off_until_a_player_turns_it_on() {
    let dir = tempfile::tempdir().unwrap();
    let mode = |player| Settings::load(dir.path()).mode_for(player, "9TEST");
    let file = dir.path().join("cloud-saves.json");
    assert_eq!(mode(PLAYER), Mode::Off);
    Settings::set_mode(dir.path(), PLAYER, Mode::Sync).unwrap();
    assert_eq!((mode(PLAYER), mode("other")), (Mode::Sync, Mode::Off));
    Settings::set_game(dir.path(), PLAYER, "9test", false).unwrap();
    assert_eq!(mode(PLAYER), Mode::Off);
    assert_eq!(Settings::load(dir.path()).mode(PLAYER), Mode::Sync);
    Settings::set_game(dir.path(), PLAYER, "9TEST", true).unwrap();
    assert_eq!(mode(PLAYER), Mode::Sync);
    let good = std::fs::read_to_string(&file).unwrap();
    for bad in [
        "",
        "{",
        "[]",
        &good.replace(":1,", ":2,"),
        &good.replace("sync", "always"),
    ] {
        std::fs::write(&file, bad).unwrap();
        assert_eq!(mode(PLAYER), Mode::Off, "{bad}");
    }
    assert!(Settings::set_mode(dir.path(), "me", Mode::Sync).is_err());
    // A damaged file is replaced, and one of a newer Ferestre is not.
    Settings::set_mode(dir.path(), PLAYER, Mode::Download).unwrap();
    assert_eq!(mode(PLAYER), Mode::Download);
    let newer = r#"{"schema":2,"players":{}}"#;
    std::fs::write(&file, newer).unwrap();
    assert!(Settings::set_mode(dir.path(), PLAYER, Mode::Off).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
}

#[test]
fn a_base_that_cannot_be_read_is_none_and_a_newer_one_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(load(dir.path()).unwrap(), Known::Nothing));
    let mut base = Base::new("p", "9TEST", "s", "f");
    base.work = Some(Work::Upload {
        target: made(&dir.path().join("a"), TWO).state,
    });
    base.save(dir.path()).unwrap();
    let Known::Base(read) = load(dir.path()).unwrap() else {
        panic!("no base");
    };
    assert_eq!(*read, base);
    let file = dir.path().join("base.json");
    let bytes = std::fs::read(&file).unwrap();
    for length in 0..bytes.len() {
        std::fs::write(&file, &bytes[..length]).unwrap();
        assert!(
            matches!(load(dir.path()).unwrap(), Known::Nothing),
            "{length}"
        );
    }
    std::fs::write(&file, r#"{"schema":2,"else":[]}"#).unwrap();
    assert!(matches!(load(dir.path()).unwrap(), Known::Newer));
}

/// Every row of the table in docs/CLOUD-SAVES.md.
#[test]
fn the_table_of_decisions() {
    use Decision::*;
    let whole = |digest: &str| Here::Whole {
        digest: digest.into(),
        is_empty: digest == "empty",
    };
    let agreed = |digest: &str| {
        Some(Agreed {
            digest: digest.into(),
            is_empty: digest == "empty",
        })
    };
    let saves = |as_agreed, digest: Option<&str>| There::Saves {
        as_agreed,
        digest: digest.map(str::to_string),
    };
    let rows = [
        // Whatever was agreed on:
        (agreed("a"), whole("b"), There::Unknown, Play),
        (None, whole("b"), There::Unknown, Play),
        (agreed("a"), Here::Unreadable, There::Unknown, Play),
        (None, Here::Absent, There::Unknown, AskNoLocal),
        (agreed("a"), Here::Absent, There::Unknown, AskNoLocal),
        (agreed("a"), whole("b"), There::Elsewhere, AskElsewhere),
        (None, Here::Absent, There::Elsewhere, AskElsewhere),
        (
            agreed("a"),
            Here::UnknownVersion,
            saves(true, None),
            CannotRead,
        ),
        (None, Here::UnknownVersion, There::Empty, CannotRead),
        (agreed("a"), Here::Unreadable, saves(true, None), OfferCloud),
        (None, Here::Unreadable, saves(false, None), OfferCloud),
        (agreed("a"), Here::Unreadable, There::Empty, CannotRead),
        // With a base:
        (agreed("a"), whole("a"), saves(true, None), Nothing),
        (agreed("empty"), whole("empty"), There::Empty, Nothing),
        (agreed("empty"), Here::Absent, There::Empty, Nothing),
        (agreed("a"), whole("b"), saves(true, None), Upload),
        (agreed("empty"), whole("b"), There::Empty, Upload),
        (agreed("a"), whole("a"), saves(false, None), Download),
        (agreed("empty"), Here::Absent, saves(false, None), Download),
        (agreed("a"), whole("a"), There::Empty, Ask),
        (agreed("a"), whole("b"), There::Empty, Ask),
        (agreed("a"), whole("empty"), There::Empty, Agree),
        (agreed("a"), whole("b"), saves(false, None), Compare),
        (agreed("a"), whole("b"), saves(false, Some("b")), Agree),
        (agreed("a"), whole("b"), saves(false, Some("c")), Ask),
        // It had saves, and the folder is gone: as without a base.
        (agreed("a"), Here::Absent, saves(true, None), Download),
        (agreed("a"), Here::Absent, There::Empty, Agree),
        // Without a base:
        (None, Here::Absent, There::Empty, Agree),
        (None, whole("empty"), There::Empty, Agree),
        (None, Here::Absent, saves(false, None), Download),
        (None, whole("empty"), saves(false, None), Download),
        (None, whole("b"), There::Empty, AskOwner),
        (None, whole("b"), saves(false, None), Compare),
        (None, whole("b"), saves(false, Some("b")), Agree),
        (None, whole("b"), saves(false, Some("c")), Ask),
    ];
    for (agreed, here, there, decision) in rows {
        let facts = Facts {
            agreed,
            made_here: false,
            here,
            there,
            most_are_gone: false,
            put_back: false,
        };
        assert_eq!(decide(&facts), decision, "{facts:?}");
    }
    let mut facts = Facts {
        agreed: None,
        made_here: true,
        here: whole("b"),
        there: There::Empty,
        most_are_gone: false,
        put_back: false,
    };
    assert_eq!(decide(&facts), Upload);
    facts.there = saves(false, Some("c"));
    assert_eq!(decide(&facts), Ask);
    facts = Facts {
        agreed: agreed("a"),
        made_here: false,
        here: whole("empty"),
        there: saves(true, None),
        most_are_gone: true,
        put_back: false,
    };
    assert_eq!(decide(&facts), Ask);
    // An old copy, with the cloud as it was.
    facts.here = whole("b");
    facts.most_are_gone = false;
    assert_eq!(decide(&facts), Upload);
    facts.put_back = true;
    assert_eq!(decide(&facts), Ask);
}

fn note(why: Why, now: u64) -> Note<'static> {
    Note {
        why,
        now,
        game_version: Some("1.2.3.4"),
    }
}

#[test]
fn a_backup_gives_back_what_went_in_from_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let backups = Backups::new(dir.path().join("backups"));
    let content = made(&dir.path().join("a"), TWO);
    let digest = content.state.digest();
    assert!(!backups.has(&digest));
    let cloud = backups.of_cloud(&content, &note(Why::Upload, 5)).unwrap();
    assert!(backups.has(&digest));
    let leaf = dir.path().join("leaf");
    put(&leaf, &content);
    std::fs::create_dir(leaf.join("files")).unwrap();
    std::fs::write(leaf.join("files/large"), "not a container").unwrap();
    let here = wgs::read(&leaf).unwrap();
    let pc = backups
        .of_folder(&leaf, &here, &note(Why::Download, 5))
        .unwrap();
    assert_eq!((cloud, pc), (1, 2));
    for number in [cloud, pc] {
        let opened = backups.open(number).unwrap();
        assert_eq!(opened.state.digest(), digest);
        for (hash, file) in opened.files {
            assert_eq!(wgs::hash_file(&file).unwrap().1, hash);
        }
    }
    let of_pc = dir.path().join("backups/000002");
    assert!(all_files(&of_pc)
        .keys()
        .all(|path| !path.ends_with("files/large")));

    // One that loses or changes a file is not one any more.
    let blob = dir
        .path()
        .join("backups/000001/blobs")
        .join(wgs::sha256(b"one"));
    std::fs::write(&blob, "ONE").unwrap();
    assert!(backups.open(cloud).is_err());
    std::fs::remove_file(blob).unwrap();
    std::fs::remove_dir_all(of_pc).unwrap();
    assert!(!backups.has(&digest));
}

#[test]
fn a_damaged_folder_is_kept_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let backups = Backups::new(dir.path().join("backups"));
    let leaf = dir.path().join("leaf");
    put(&leaf, &made(&dir.path().join("a"), TWO));
    std::fs::write(leaf.join(wgs::INDEX), "cut").unwrap();
    let here = wgs::read(&leaf).unwrap();
    let number = backups
        .of_folder(&leaf, &here, &note(Why::Choice, 5))
        .unwrap();
    assert_eq!(backups.get(number).unwrap().digest, None);
    let kept = dir.path().join("backups/000001/wgs").join(wgs::INDEX);
    assert_eq!(std::fs::read(kept).unwrap(), b"cut");
    assert!(backups.open(number).is_err());
}

#[test]
fn old_backups_go_and_those_that_matter_stay() {
    const DAY: u64 = 24 * 60 * 60;
    let dir = tempfile::tempdir().unwrap();
    let backups = Backups::new(dir.path().join("backups"));
    let now = 1000 * DAY;
    let mut digests = Vec::new();
    for at in 0..20u8 {
        let (why, time) = match at {
            0 => (Why::Choice, now - 29 * DAY),
            1 => (Why::Choice, now - 31 * DAY),
            // The clock was wrong, or is.
            2 => (Why::Choice, now + 100 * DAY),
            _ => (Why::Played, now),
        };
        let content = made(&dir.path().join("a"), &[("slot", &[("data", &[at])])]);
        backups.of_cloud(&content, &note(why, time)).unwrap();
        digests.push(content.state.digest());
    }
    backups.tidy(Some(&digests[4]), now);
    let left: Vec<u32> = backups.all().iter().map(|it| it.number).collect();
    assert_eq!(left, [1, 3, 5, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20]);
    // What is about to be replaced is not the next to go.
    assert!(backups.renew(&digests[4]) && !backups.renew(&digests[5]));
    backups.tidy(None, now);
    let left: Vec<u32> = backups.all().iter().map(|it| it.number).collect();
    assert_eq!(left, [1, 3, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21]);
}
