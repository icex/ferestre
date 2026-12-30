//! What kind of drive a folder is on, as `/sys` has it: through partitions, LVM,
//! encryption, RAID, bcache, btrfs, overlays and images in a file, down to the
//! drives themselves. Of several the slowest counts.

use crate::transfers::mount_directory;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

/// How many layers may be on top of a drive.
const LAYERS: u32 = 12;

/// The later ones are the worse ones for a suspended game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Drive {
    Nvme,
    Unknown,
    SataSsd,
    /// An SD card, or the eMMC of a small computer.
    Card,
    Usb,
    HardDisk,
    Network,
    /// No drive: what is there is in memory.
    Memory,
}

impl Drive {
    pub fn text(self) -> &'static str {
        match self {
            Drive::Nvme => "NVMe drive",
            Drive::Unknown => "Unknown kind of drive",
            Drive::SataSsd => "SATA SSD",
            Drive::Card => "SD card or built-in flash memory",
            Drive::Usb => "USB drive",
            Drive::HardDisk => "Hard disk",
            Drive::Network => "Network drive",
            Drive::Memory => "Memory, not a drive",
        }
    }

    /// For programs that read it.
    pub fn name(self) -> &'static str {
        match self {
            Drive::Nvme => "nvme",
            Drive::Unknown => "unknown",
            Drive::SataSsd => "sata-ssd",
            Drive::Card => "sd-card",
            Drive::Usb => "usb",
            Drive::HardDisk => "hard-disk",
            Drive::Network => "network",
            Drive::Memory => "memory",
        }
    }

    /// What it means for the player that this is not an NVMe drive.
    pub fn warning(self) -> Option<&'static str> {
        Some(match self {
            Drive::Nvme => return None,
            Drive::Unknown => {
                "Ferestre cannot tell what kind of drive this is. On anything but an NVMe drive, \
                 suspending and resuming a big game takes longer."
            }
            Drive::SataSsd => {
                "This is a SATA SSD, not an NVMe drive. Suspending and resuming a big game takes \
                 several times as long, and each time wears the SSD a little."
            }
            Drive::Card => {
                "This is an SD card or built-in flash memory, not an NVMe drive. It is slow, and \
                 it wears out sooner: gigabytes are written each time."
            }
            Drive::Usb => {
                "This is a USB drive, not an NVMe drive. It may be slow. If it is unplugged while \
                 a game is suspended, the game is lost."
            }
            Drive::HardDisk => {
                "This is a hard disk, not an NVMe drive. A big game may need a minute each way. \
                 What the disk is too slow for stays in memory and on the graphics card."
            }
            Drive::Network => {
                "This is a network drive, not an NVMe drive. It is slow, and if the connection \
                 breaks while a game is suspended, the game is lost."
            }
            Drive::Memory => "This is in memory, not on a drive.",
        })
    }
}

/// One line of `mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mount {
    id: u64,
    /// The block device's number, or one that stands for no device.
    pub(super) device: String,
    pub(super) at: PathBuf,
    kind: String,
    source: String,
    options: String,
}

/// What is mounted, and the drives that `sys`, a `/sys`, has.
pub(super) struct Drives {
    sys: PathBuf,
    pub(super) mounts: Vec<Mount>,
}

impl Drives {
    pub(super) fn look(sys: &Path) -> Drives {
        let mounts = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
        Drives {
            sys: sys.into(),
            mounts: mounts.split(|b| *b == b'\n').filter_map(mount).collect(),
        }
    }

    /// The mount that a folder is on.
    pub(super) fn mount_of(&self, folder: &Path) -> Option<&Mount> {
        let (_, id) = mount_directory(folder).ok()?;
        self.mounts.iter().find(|mount| mount.id == id)
    }

    pub(super) fn under(&self, mount: &Mount) -> Drive {
        self.under_mount(mount, LAYERS)
    }

    fn under_folder(&self, folder: &Path, layers: u32) -> Drive {
        let mount = self.mount_of(folder);
        mount.map_or(Drive::Unknown, |it| self.under_mount(it, layers))
    }

    fn under_mount(&self, mount: &Mount, layers: u32) -> Drive {
        let Some(layers) = layers.checked_sub(1) else {
            return Drive::Unknown;
        };
        match mount.kind.as_str() {
            "tmpfs" | "ramfs" | "devtmpfs" => return Drive::Memory,
            "nfs" | "nfs4" | "cifs" | "smb3" | "9p" | "ceph" | "afs" | "fuse.sshfs"
            | "fuse.rclone" | "fuse.davfs" | "davfs" | "fuse.glusterfs" => return Drive::Network,
            "overlay" => {
                let upper = mount.options.split(',');
                let upper = upper.filter_map(|it| it.strip_prefix("upperdir=")).next();
                return upper.map_or(Drive::Unknown, |upper| {
                    self.under_folder(Path::new(upper), layers)
                });
            }
            _ => {}
        }
        if !mount.device.starts_with("0:") {
            let device = self.sys.join("dev/block").join(&mount.device);
            return self.under_device(&device, layers);
        }
        // One that names its drives itself, all of them or only one.
        let names = mount
            .source
            .split(':')
            .filter(|it| it.starts_with("/dev/"))
            .filter_map(|it| {
                let device = std::fs::canonicalize(it).unwrap_or_else(|_| it.into());
                Some(device.file_name()?.to_owned())
            });
        let mut names: Vec<OsString> = names.collect();
        if mount.kind == "btrfs" {
            let all = entries(&self.sys.join("fs/btrfs"));
            let all = all.iter().map(|it| entries(&it.join("devices")));
            let all = all.map(|it| {
                it.iter()
                    .filter_map(|it| Some(it.file_name()?.to_owned()))
                    .collect()
            });
            let is_it = |all: &Vec<OsString>| all.iter().any(|name| names.contains(name));
            if let Some(all) = all.into_iter().find(is_it) {
                names = all;
            }
        }
        let class = self.sys.join("class/block");
        let drives = names
            .iter()
            .map(|name| self.under_device(&class.join(name), layers));
        drives.max().unwrap_or(Drive::Unknown)
    }

    /// `device` is a folder or a link in `/sys`.
    fn under_device(&self, device: &Path, layers: u32) -> Drive {
        let (Some(layers), Ok(mut dir)) = (layers.checked_sub(1), device.canonicalize()) else {
            return Drive::Unknown;
        };
        if dir.join("partition").exists() {
            dir.pop();
        }
        let below = entries(&dir.join("slaves"));
        if let Some(worst) = below.iter().map(|it| self.under_device(it, layers)).max() {
            return worst;
        }
        let text = |name: &str| {
            let text = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
            text.trim().to_string()
        };
        let image = text("loop/backing_file");
        if !image.is_empty() {
            let folder = Path::new(&image).parent().unwrap_or(Path::new("/"));
            return self.under_folder(folder, layers);
        }
        let goes_by = |bus: &str| {
            dir.components().any(|part| match part {
                Component::Normal(name) => name
                    .to_str()
                    .and_then(|name| name.strip_prefix(bus))
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())),
                _ => false,
            })
        };
        let turns = text("queue/rotational") == "1";
        let name = dir.file_name().and_then(|name| name.to_str());
        match name.unwrap_or_default() {
            name if name.starts_with("zram") || name.starts_with("ram") => Drive::Memory,
            name if name.starts_with("nbd") || name.starts_with("rbd") => Drive::Network,
            _ if goes_by("session") => Drive::Network,
            _ if goes_by("usb") => Drive::Usb,
            name if name.starts_with("nvme") => match text("device/transport").as_str() {
                "tcp" | "rdma" | "fc" => Drive::Network,
                _ => Drive::Nvme,
            },
            name if name.starts_with("mmcblk") => Drive::Card,
            // Others may be a virtual computer's, which says anything.
            name if name.starts_with("sd")
                && (goes_by("ata") || text("device/vendor") == "ATA") =>
            {
                if turns {
                    Drive::HardDisk
                } else {
                    Drive::SataSsd
                }
            }
            name if name.starts_with("sd") && turns => Drive::HardDisk,
            _ => Drive::Unknown,
        }
    }
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

fn mount(line: &[u8]) -> Option<Mount> {
    let mut words = line.split(|b| *b == b' ');
    let text = |word: Option<&[u8]>| Some(String::from_utf8_lossy(&plain(word?)).into_owned());
    let id = text(words.next())?.parse().ok()?;
    let device = text(words.nth(1))?;
    let at = OsString::from_vec(plain(words.nth(1)?)).into();
    words.find(|word| *word == b"-")?;
    Some(Mount {
        id,
        device,
        at,
        kind: text(words.next())?,
        source: text(words.next())?,
        options: text(words.next()).unwrap_or_default(),
    })
}

/// A word of `mountinfo` without its `\040` for a space and the like.
fn plain(word: &[u8]) -> Vec<u8> {
    let mut plain = Vec::new();
    let mut rest = word;
    while let Some((first, after)) = rest.split_first() {
        let number = rest.get(1..4).and_then(|it| std::str::from_utf8(it).ok());
        let number = number.and_then(|it| u8::from_str_radix(it, 8).ok());
        match number.filter(|_| *first == b'\\') {
            Some(byte) => {
                plain.push(byte);
                rest = &rest[4..];
            }
            None => {
                plain.push(*first);
                rest = after;
            }
        }
    }
    plain
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A stand-in for `/sys`.
    pub(in crate::suspend) struct Sys(pub tempfile::TempDir);

    impl Sys {
        pub(in crate::suspend) fn new() -> Sys {
            Sys(tempfile::tempdir().unwrap())
        }

        /// A block device at `path` below `devices`, by its number.
        pub(in crate::suspend) fn device(&self, number: &str, path: &str, files: &[(&str, &str)]) {
            let dir = self.0.path().join("devices").join(path);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in files {
                let file = dir.join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, format!("{text}\n")).unwrap();
            }
            for (class, name) in [
                ("dev/block", number),
                ("class/block", dir.file_name().unwrap().to_str().unwrap()),
            ] {
                let class = self.0.path().join(class);
                std::fs::create_dir_all(&class).unwrap();
                symlink(&dir, class.join(name)).unwrap();
            }
        }

        /// Have the device at `path` lie on those `below`.
        fn on(&self, path: &str, below: &[&str]) {
            let devices = self.0.path().join("devices");
            let slaves = devices.join(path).join("slaves");
            std::fs::create_dir_all(&slaves).unwrap();
            for below in below {
                let below = devices.join(below);
                symlink(&below, slaves.join(below.file_name().unwrap())).unwrap();
            }
        }

        fn under(&self, line: &str) -> Drive {
            let drives = Drives {
                sys: self.0.path().into(),
                mounts: Vec::new(),
            };
            drives.under(&mount(line.as_bytes()).unwrap())
        }

        fn ext4(&self, number: &str) -> Drive {
            self.under(&format!("36 25 {number} / /mnt rw - ext4 /dev/x rw"))
        }
    }

    const NVME: &str = "pci0000:00/0000:01:00.0/nvme/nvme0/nvme0n1";
    const SSD: &str = "pci0000:00/0000:00:17.0/ata3/host2/target2:0:0/2:0:0:0/block/sda";
    const HARD: &str = "pci0000:00/0000:00:17.0/ata4/host3/target3:0:0/3:0:0:0/block/sdb";
    const STICK: &str = "pci0000:00/0000:00:14.0/usb2/2-1/host6/target6:0:0/6:0:0:0/block/sdc";

    fn computer() -> Sys {
        let sys = Sys::new();
        let part = [("partition", "2")];
        sys.device("259:0", NVME, &[("queue/rotational", "0")]);
        sys.device("259:2", &format!("{NVME}/nvme0n1p2"), &part);
        sys.device("8:0", SSD, &[("queue/rotational", "0")]);
        sys.device("8:2", &format!("{SSD}/sda2"), &part);
        sys.device("8:16", HARD, &[("queue/rotational", "1")]);
        sys.device("8:18", &format!("{HARD}/sdb2"), &part);
        sys.device("8:32", STICK, &[("queue/rotational", "1")]);
        sys
    }

    #[test]
    fn each_kind_of_drive_is_told_from_the_others() {
        let sys = computer();
        let virtio = "pci0000:00/virtio4/host0/target0:0:0/0:0:0:0/block/sdd";
        let sas = "pci0000:00/0000:02:00.0/host8/port-8:0/target8:0:0/8:0:0:0/block/sde";
        let iscsi = "platform/host9/session1/target9:0:0/9:0:0:0/block/sdf";
        let still = ("queue/rotational", "0");
        let turns = ("queue/rotational", "1");
        for (number, path, files, is) in [
            (
                "8:48",
                virtio,
                vec![still, ("device/vendor", "QEMU")],
                Drive::Unknown,
            ),
            (
                "8:64",
                sas,
                vec![still, ("device/vendor", "ATA     ")],
                Drive::SataSsd,
            ),
            ("8:80", iscsi, vec![turns], Drive::Network),
            ("8:96", "pci0/host1/block/sdg", vec![turns], Drive::HardDisk),
            (
                "253:0",
                "pci0/virtio1/block/vda",
                vec![turns],
                Drive::Unknown,
            ),
            (
                "179:0",
                "pci0/mmc_host/mmc0/mmc0:1/block/mmcblk0",
                vec![still],
                Drive::Card,
            ),
            ("251:0", "virtual/block/zram0", vec![still], Drive::Memory),
            ("43:0", "virtual/block/nbd0", vec![still], Drive::Network),
            (
                "259:9",
                "virtual/nvme-fabrics/ctl/nvme1/nvme1n1",
                vec![("device/transport", "tcp")],
                Drive::Network,
            ),
            (
                "259:8",
                "pci0/usb4/4-2/nvme/nvme2/nvme2n1",
                vec![still],
                Drive::Usb,
            ),
        ] {
            sys.device(number, path, &files);
            assert_eq!(sys.ext4(number), is, "{path}");
        }
        for (number, is) in [
            ("259:0", Drive::Nvme),
            ("259:2", Drive::Nvme),
            ("8:2", Drive::SataSsd),
            ("8:18", Drive::HardDisk),
            ("8:32", Drive::Usb),
            ("7:77", Drive::Unknown),
        ] {
            assert_eq!(sys.ext4(number), is, "{number}");
        }
        for (kind, is) in [
            ("tmpfs", Drive::Memory),
            ("nfs4", Drive::Network),
            ("fuse.sshfs", Drive::Network),
            ("zfs", Drive::Unknown),
            ("overlay", Drive::Unknown),
        ] {
            let line = format!("36 25 0:52 / /mnt rw shared:1 - {kind} it rw");
            assert_eq!(sys.under(&line), is, "{kind}");
        }
    }

    #[test]
    fn the_drives_below_are_found_and_the_slowest_counts() {
        let sys = computer();
        let part = |disk: &str, name: &str| format!("{disk}/{name}");
        let (nvme, ssd, hard) = (
            part(NVME, "nvme0n1p2"),
            part(SSD, "sda2"),
            part(HARD, "sdb2"),
        );
        // Encryption on LVM on a partition.
        sys.device("254:0", "virtual/block/dm-0", &[]);
        sys.on("virtual/block/dm-0", &[&nvme]);
        sys.device("254:1", "virtual/block/dm-1", &[]);
        sys.on("virtual/block/dm-1", &["virtual/block/dm-0"]);
        assert_eq!(sys.ext4("254:1"), Drive::Nvme);
        // RAID with a partition of its own, and bcache on that.
        sys.device("9:0", "virtual/block/md0", &[]);
        sys.on("virtual/block/md0", &[&nvme, &ssd]);
        sys.device("259:5", "virtual/block/md0/md0p1", &[("partition", "1")]);
        assert_eq!(sys.ext4("259:5"), Drive::SataSsd);
        sys.device("252:0", "virtual/block/bcache0", &[]);
        sys.on("virtual/block/bcache0", &[&hard, &nvme]);
        assert_eq!(sys.ext4("252:0"), Drive::HardDisk);
        // One that lies on itself.
        sys.device("254:9", "virtual/block/dm-9", &[]);
        sys.on("virtual/block/dm-9", &["virtual/block/dm-9"]);
        assert_eq!(sys.ext4("254:9"), Drive::Unknown);

        let btrfs = |drive: &str| format!("36 25 0:30 /@home /home rw - btrfs /dev/{drive} rw");
        let group = |id: &str, names: &[&str]| {
            let dir = sys.0.path().join("fs/btrfs").join(id).join("devices");
            std::fs::create_dir_all(&dir).unwrap();
            for name in names {
                std::fs::write(dir.join(name), "").unwrap();
            }
        };
        assert_eq!(sys.under(&btrfs("nvme0n1p2")), Drive::Nvme);
        group("1", &["sda2"]);
        group("2", &["nvme0n1p2", "sdb2"]);
        assert_eq!(sys.under(&btrfs("nvme0n1p2")), Drive::HardDisk);
        assert_eq!(sys.under(&btrfs("sda2")), Drive::SataSsd);
        assert_eq!(sys.under(&btrfs("dm-1")), Drive::Nvme);
        let line = "36 25 0:31 / /pool rw - bcachefs /dev/nvme0n1p2:/dev/sda2 rw";
        assert_eq!(sys.under(line), Drive::SataSsd);
    }

    /// An overlay, and an image in a file: both lie in a folder of this computer.
    #[test]
    fn what_lies_in_a_folder_is_on_the_drive_of_that() {
        let sys = Sys::new();
        let here = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let drives = Drives::look(sys.0.path());
        let own = drives.mount_of(here.path()).unwrap();
        // One that is on no block device has nothing that could be stood in for.
        if own.device.starts_with("0:") {
            return;
        }
        sys.device(&own.device, NVME, &[]);
        let image = here.path().join("home.img");
        let image = [("loop/backing_file", image.to_str().unwrap())];
        sys.device("7:0", "virtual/block/loop0", &image);
        for line in [
            format!(
                "1 1 0:9 / /x rw - overlay overlay rw,lowerdir=/a,upperdir={},workdir=/b",
                here.path().display()
            ),
            "1 1 7:0 / /x rw - ext4 /dev/loop0 rw".into(),
        ] {
            assert_eq!(
                drives.under(&mount(line.as_bytes()).unwrap()),
                Drive::Nvme,
                "{line}"
            );
        }
    }

    #[test]
    fn a_line_of_mountinfo_is_read() {
        let line = br"41 2 259:2 /@x /mnt/big\040drive\134 rw,noatime shared:1 master:2 - ext4 /dev/nvme0n1p2 rw";
        let it = mount(line).unwrap();
        assert_eq!((it.id, it.device.as_str()), (41, "259:2"));
        assert_eq!(it.at, Path::new("/mnt/big drive\\"));
        assert_eq!(
            (it.kind.as_str(), it.source.as_str()),
            ("ext4", "/dev/nvme0n1p2")
        );
        assert_eq!(mount(b""), None);
        assert_eq!(mount(b"41 2 259:2 / /mnt rw"), None);
    }

    #[test]
    fn only_an_nvme_drive_has_no_warning() {
        use Drive::*;
        for drive in [Unknown, SataSsd, Card, Usb, HardDisk, Network, Memory] {
            assert!(drive.warning().is_some() && drive > Nvme);
        }
        assert_eq!(Nvme.warning(), None);
    }
}
