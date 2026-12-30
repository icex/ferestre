//! One open graphics device, and the calls of the amdgpu driver that are
//! needed. The numbers and layouts are the kernel's (`amdgpu_drm.h`, `drm.h`);
//! they are written out here because the headers of the systems that Ferestre
//! is built on do not have all of them.

use crate::faults;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Error, ErrorKind};
use std::ops::Range;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

pub const PAGE: u64 = 4096;
pub const VRAM: u64 = 0x4;
pub const GTT: u64 = 0x2;
/// What a program needs for queues that it fills without the kernel.
pub const DOORBELL: u64 = 0x40;
/// Flags of a buffer.
pub const CPU_ACCESS: u64 = 1;
pub const NO_CPU_ACCESS: u64 = 1 << 1;
pub const ALWAYS_VALID: u64 = 1 << 6;
pub const ENCRYPTED: u64 = 1 << 10;
pub const DCC: u64 = 1 << 16;
/// Flags of a GPU mapping.
const DELAY_UPDATE: u64 = 1;
pub const READ: u32 = 1 << 1;
pub const WRITE: u32 = 1 << 2;
pub const EXECUTE: u32 = 1 << 3;

const SYNCOBJ_CREATE: u64 = 0xc008_64bf;
const SYNCOBJ_DESTROY: u64 = 0xc008_64c0;
const SYNCOBJ_WAIT: u64 = 0xc028_64c3;
const SYNCOBJ_QUERY: u64 = 0xc018_64cb;
const SYNCOBJ_TIMELINE_SIGNAL: u64 = 0xc018_64cd;
const GEM_CLOSE: u64 = 0x4008_6409;
pub const PRIME_HANDLE_TO_FD: u64 = 0xc00c_642d;
#[cfg(feature = "faults")]
const PRIME_FD_TO_HANDLE: u64 = 0xc00c_642e;
pub const SYNCOBJ_HANDLE_TO_FD: u64 = 0xc010_64c1;
const SYNCOBJ_FD_TO_HANDLE: u64 = 0xc010_64c2;
const GEM_CREATE: u64 = 0xc020_6440;
pub const GEM_MMAP: u64 = 0xc008_6441;
const CTX: u64 = 0xc010_6442;
const CS: u64 = 0xc018_6444;
const INFO: u64 = 0x4020_6445;
const GEM_METADATA: u64 = 0xc120_6446;
const GEM_WAIT_IDLE: u64 = 0xc010_6447;
const GEM_VA: u64 = 0x4040_6448;
const WAIT_CS: u64 = 0xc020_6449;
const GEM_OP: u64 = 0xc018_6450;
pub const GEM_USERPTR: u64 = 0xc018_6451;
const GEM_LIST_HANDLES: u64 = 0xc010_6459;

const DMA: u32 = 2;
/// The engines that a game gives work to, by the kernel's numbers: drawing,
/// calculating and copying.
pub const ENGINES: [u32; 3] = [0, 1, DMA];

/// A buffer as a file (dma-buf), which is one and the same wherever it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holders {
    /// Of all such files since the computer started, only this one has it.
    pub number: u64,
    /// How many descriptors, mappings and card files have it.
    pub count: u64,
}

impl Holders {
    /// Out of `/proc/PID/fdinfo/FD`.
    pub fn read(info: &str) -> Option<Holders> {
        let field = |name| {
            let mut lines = info.lines();
            lines.find_map(|line| line.strip_prefix(name)?.trim().parse().ok())
        };
        Some(Holders {
            number: field("ino:")?,
            count: field("count:")?,
        })
    }
}

/// What a syncobj says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sync {
    /// Nobody has given it anything to wait for.
    Empty,
    Signalled,
    /// A timeline that has come to this point.
    Point(u64),
    /// What it stands for has not ended.
    Pending,
}

fn is_error(done: &std::io::Result<()>, number: i32) -> bool {
    matches!(done, Err(error) if error.raw_os_error() == Some(number))
}

/// A buffer as the kernel lists it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Entry {
    pub handle: u32,
    flags: u32,
    pub size: u64,
    pub domains: u64,
    pub flags_of_buffer: u64,
    /// In bytes, or in pages before Linux 6.18.59, 7.2.13 and 7.3: see [`Card::align`].
    align: u64,
}

impl Entry {
    pub fn is_import(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// Where a buffer, or a part of it, is in the GPU's address space.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct GpuMap {
    pub addr: u64,
    pub size: u64,
    pub offset: u64,
    pub flags: u64,
}

/// What the driver keeps with a buffer for whoever opens it.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    pub flags: u64,
    pub tiling: u64,
    pub data: Vec<u32>,
}

/// The most words of [`Metadata::data`].
pub const WORDS: usize = 64;

/// Bytes of one kind of memory.
#[derive(Debug, Clone, Copy)]
pub struct Heap {
    /// All that is not taken for good.
    pub usable: u64,
    pub free: u64,
}

#[repr(C)]
struct RawMetadata {
    handle: u32,
    op: u32,
    flags: u64,
    tiling: u64,
    size: u32,
    data: [u32; WORDS],
}

#[repr(C)]
#[derive(Default)]
struct Va {
    handle: u32,
    pad: u32,
    operation: u32,
    flags: u32,
    addr: u64,
    offset: u64,
    size: u64,
    unused: [u64; 3],
}

#[repr(C)]
#[derive(Default)]
struct SyncobjWait {
    handles: u64,
    timeout: i64,
    count: u32,
    flags: u32,
    first: u32,
    pad: u32,
    deadline: u64,
}

#[repr(C)]
struct Ib {
    pad: u32,
    flags: u32,
    addr: u64,
    bytes: u32,
    engine: u32,
    instance: u32,
    ring: u32,
}

pub struct Card {
    fd: OwnedFd,
    addresses: OnceLock<Addresses>,
}

/// The addresses that the kernel lets a program use.
struct Addresses {
    upper_half: UpperHalf,
    halves: Vec<Range<u64>>,
}

/// A GPU address of 48 bits is given to the kernel with its uppermost bit in all
/// those above it, as on the CPU. So there are addresses from zero on, and others
/// at the upper end. Mesa gives a game's buffers mostly those.
#[derive(Clone, Copy)]
struct UpperHalf {
    /// The first address, without the bits above.
    from: u64,
    /// Those bits. None where the card has no such addresses.
    bits: u64,
}

impl UpperHalf {
    /// The address that the kernel takes for `addr`, which has those bits or not.
    fn whole(self, addr: u64) -> u64 {
        if addr >= self.from {
            addr | self.bits
        } else {
            addr
        }
    }
}

/// Now on the clock that the driver's limits are on, and `after` later.
fn until(after: Duration) -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // Safety: it only writes to `now`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64 + after.as_nanos() as u64
}

impl Card {
    pub fn open(node: &Path) -> Result<Card> {
        let file = File::options().read(true).write(true).open(node);
        let file = file.with_context(|| format!("cannot open {}", node.display()))?;
        Ok(Card::of(file.into()))
    }

    pub fn of(fd: OwnedFd) -> Card {
        Card {
            fd,
            addresses: OnceLock::new(),
        }
    }

    pub fn fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }

    /// `argument` must be what `request` takes, and any pointer in it good.
    fn call<T>(&self, request: u64, argument: &mut T) -> std::io::Result<()> {
        faults::pass()?;
        loop {
            // Safety: the size of `argument` is part of `request`, and every
            // caller here pairs the two as the kernel's header does.
            let done = unsafe { libc::ioctl(self.fd(), request as _, argument as *mut T) };
            if done != -1 {
                return Ok(());
            }
            let error = Error::last_os_error();
            if !matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) {
                return Err(error);
            }
        }
    }

    /// All buffers, in the order of their numbers.
    pub fn buffers(&self) -> Result<Vec<Entry>> {
        #[repr(C)]
        struct List {
            entries: u64,
            count: u32,
            pad: u32,
        }
        let mut entries: Vec<Entry> = Vec::new();
        loop {
            let mut list = List {
                entries: entries.as_mut_ptr() as u64,
                count: entries.len() as u32,
                pad: 0,
            };
            self.call(GEM_LIST_HANDLES, &mut list)
                .context("this kernel cannot list a game's graphics buffers")?;
            let count = list.count as usize;
            if count <= entries.len() {
                entries.truncate(count);
                entries.sort_by_key(|entry| entry.handle);
                return Ok(entries);
            }
            entries.resize(count, Entry::default());
        }
    }

    /// The alignment that buffer `handle` was made with, in bytes with every kernel.
    pub fn align(&self, handle: u32) -> Result<u64> {
        // As for `create`: size, alignment, domains and flags.
        let mut made = [0u64; 4];
        self.call(
            GEM_OP,
            &mut [u64::from(handle), made.as_mut_ptr() as u64, 0],
        )
        .context("this kernel does not tell how a graphics buffer was made")?;
        Ok(made[1])
    }

    /// The first address of a buffer in the upper half, if the card has one.
    pub fn upper_half(&self) -> Result<Option<u64>> {
        let half = self.halves()?;
        Ok((half.bits != 0).then(|| half.whole(half.from)))
    }

    /// The addresses that a buffer can have: one piece, or two with a hole between them.
    pub fn addresses(&self) -> Result<Vec<Range<u64>>> {
        self.halves()?;
        let addresses = self.addresses.get().context("the card has no addresses")?;
        Ok(addresses.halves.clone())
    }

    fn halves(&self) -> Result<UpperHalf> {
        if let Some(it) = self.addresses.get() {
            return Ok(it.upper_half);
        }
        // The first part of all that there is to know about the card.
        let mut about = [0u64; 44];
        self.info(0x16, 0, &mut about)
            .context("cannot ask for the card's addresses")?;
        let (from, bits) = (about[19], about[42]);
        let halves = [about[18]..about[19], about[42]..about[43]];
        let addresses = Addresses {
            upper_half: UpperHalf { from, bits },
            halves: halves.into_iter().filter(|it| !it.is_empty()).collect(),
        };
        Ok(self.addresses.get_or_init(|| addresses).upper_half)
    }

    /// Where buffer `handle` is in the GPU's address space, in the order of the
    /// addresses.
    pub fn gpu_maps(&self, handle: u32) -> Result<Vec<GpuMap>> {
        #[repr(C)]
        struct Op {
            handle: u32,
            op: u32,
            value: u64,
            count: u32,
            pad: u32,
        }
        let mut maps: Vec<GpuMap> = Vec::new();
        loop {
            let mut op = Op {
                handle,
                op: 2,
                value: maps.as_mut_ptr() as u64,
                count: maps.len() as u32,
                pad: 0,
            };
            self.call(GEM_OP, &mut op)
                .context("this kernel does not tell where graphics buffers are")?;
            let count = op.count as usize;
            if count <= maps.len() {
                maps.truncate(count);
                let half = self.halves()?;
                for map in &mut maps {
                    map.flags &= !DELAY_UPDATE;
                    // Before Linux 6.18.65, 7.3.5 and 7.4 the kernel gives the address
                    // without its upper bits, and does not take it back like that.
                    map.addr = half.whole(map.addr);
                }
                maps.sort_by_key(|map| map.addr);
                return Ok(maps);
            }
            maps.resize(count, GpuMap::default());
        }
    }

    /// Have the kernel keep buffer `handle` in `domains`, as far as there is room.
    pub fn belongs(&self, handle: u32, domains: u64) -> Result<()> {
        #[repr(C)]
        struct Op {
            handle: u32,
            op: u32,
            value: u64,
            unused: u64,
        }
        let mut op = Op {
            handle,
            op: 1,
            value: domains,
            unused: 0,
        };
        self.call(GEM_OP, &mut op)
            .context("cannot say where a graphics buffer belongs")
    }

    /// The card's own memory that nobody uses.
    pub fn free(&self) -> Result<u64> {
        Ok(self.heaps()?[0].free)
    }

    /// The card's own memory, and what it may use of the computer's (GTT).
    pub fn heaps(&self) -> Result<[Heap; 2]> {
        // Of three kinds each: all, what can be used, what is used, the most at once.
        let mut memory = [0u64; 12];
        self.info(0x19, 0, &mut memory)
            .context("cannot ask how much graphics memory is free")?;
        Ok([0, 8].map(|at| Heap {
            usable: memory[at + 1],
            free: memory[at + 1].saturating_sub(memory[at + 2]),
        }))
    }

    /// How much of what belongs on the card is not there.
    pub fn missing(&self) -> Result<u64> {
        let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", self.fd()))?;
        let field = |name| {
            let mut lines = info.lines();
            let kib = lines.find_map(|line| line.strip_prefix(name)?.split_whitespace().next());
            kib.and_then(|kib| kib.parse::<u64>().ok()).unwrap_or(0) << 10
        };
        Ok(field("amd-requested-vram:").saturating_sub(field("drm-resident-vram:")))
    }

    pub fn create(&self, size: u64, align: u64, domains: u64, flags: u64) -> Result<u32> {
        let mut create = [size, align, domains, flags];
        self.call(GEM_CREATE, &mut create)
            .with_context(|| format!("no graphics memory for a buffer of {} KiB", size >> 10))?;
        Ok(create[0] as u32)
    }

    /// Twice if need be: what is left behind is in the way of the next copy.
    pub fn close(&self, handle: u32) {
        let close = || self.call(GEM_CLOSE, &mut [handle, 0]);
        let _ = close().or_else(|_| close());
    }

    /// Say that we are done with the game's GPU address space. The kernel takes
    /// whoever changed it last for its user, and stops it for good when that one
    /// is killed. It forgets who that was when a descriptor is closed.
    pub fn leave(&self) {
        if !faults::is_careless() {
            drop(self.fd.try_clone());
        }
    }

    /// Lend `size` bytes of this process's own memory at `memory` to the GPU.
    pub fn lend(&self, memory: *mut u8, size: u64) -> Result<u32> {
        #[repr(C)]
        struct Userptr {
            addr: u64,
            size: u64,
            flags: u32,
            handle: u32,
        }
        let mut userptr = Userptr {
            addr: memory as u64,
            size,
            // Only ordinary memory, checked now, and let go when it is freed.
            flags: 1 << 1 | 1 << 2 | 1 << 3,
            handle: 0,
        };
        self.call(GEM_USERPTR, &mut userptr)
            .context("cannot lend memory to the GPU")?;
        Ok(userptr.handle)
    }

    fn va(&self, handle: u32, operation: u32, map: GpuMap) -> std::io::Result<()> {
        let mut va = Va {
            handle,
            operation,
            flags: map.flags as u32,
            addr: map.addr,
            offset: map.offset,
            size: map.size,
            ..Va::default()
        };
        let done = self.call(GEM_VA, &mut va);
        self.leave();
        done
    }

    pub fn map(&self, handle: u32, map: GpuMap) -> Result<()> {
        self.va(handle, 1, map)
            .with_context(|| format!("cannot map buffer {handle} at {:#x}", map.addr))
    }

    pub fn unmap(&self, handle: u32, addr: u64, size: u64) {
        let map = GpuMap {
            addr,
            size,
            ..GpuMap::default()
        };
        let _ = self.va(handle, 2, map).or_else(|_| self.va(handle, 2, map));
    }

    /// Where in the device a program maps buffer `handle` for itself. An error
    /// for one that it cannot map.
    pub fn mmap_offset(&self, handle: u32) -> std::io::Result<u64> {
        let mut offset = u64::from(handle);
        self.call(GEM_MMAP, &mut offset)?;
        Ok(offset)
    }

    /// Whether a buffer is a program's own memory that it has lent to the card.
    pub fn is_lent(&self, entry: &Entry) -> bool {
        entry.flags_of_buffer & NO_CPU_ACCESS == 0 && self.mmap_offset(entry.handle).is_err()
    }

    pub fn metadata(&self, handle: u32) -> Result<Metadata> {
        let mut raw = RawMetadata {
            handle,
            op: 2,
            flags: 0,
            tiling: 0,
            size: 0,
            data: [0; WORDS],
        };
        self.call(GEM_METADATA, &mut raw)
            .context("cannot read what belongs to a buffer")?;
        let words = (raw.size as usize).div_ceil(4).min(WORDS);
        Ok(Metadata {
            flags: raw.flags,
            tiling: raw.tiling,
            data: raw.data[..words].to_vec(),
        })
    }

    pub fn set_metadata(&self, handle: u32, metadata: &Metadata) -> Result<()> {
        let mut raw = RawMetadata {
            handle,
            op: 1,
            flags: metadata.flags,
            tiling: metadata.tiling,
            size: metadata.data.len() as u32 * 4,
            data: [0; WORDS],
        };
        raw.data[..metadata.data.len()].copy_from_slice(&metadata.data);
        self.call(GEM_METADATA, &mut raw)
            .context("cannot write what belongs to a buffer")
    }

    /// Wait until the GPU has finished with buffer `handle`.
    pub fn wait_idle(&self, handle: u32, limit: Duration) -> Result<()> {
        #[repr(C)]
        struct Wait {
            handle: u32,
            flags: u32,
            timeout: u64,
        }
        let mut wait = Wait {
            handle,
            flags: 0,
            timeout: until(limit),
        };
        self.call(GEM_WAIT_IDLE, &mut wait)
            .context("cannot wait for the GPU")?;
        if wait.handle != 0 {
            bail!("the game's work on the GPU does not end");
        }
        Ok(())
    }

    /// How many hold buffer `handle` as one that can be shared, this look at it
    /// included. The same for all that nobody else has.
    pub fn holders(&self, handle: u32) -> Result<Holders> {
        // With the flags of Mesa: if this is the first time, the file stays for the program.
        let mut prime = [handle, (libc::O_CLOEXEC | libc::O_RDWR) as u32, 0];
        self.call(PRIME_HANDLE_TO_FD, &mut prime)
            .context("cannot see whether a buffer is shared")?;
        // Safety: the kernel has just made this descriptor for us.
        let buffer = unsafe { OwnedFd::from_raw_fd(prime[2] as i32) };
        let info = format!("/proc/self/fdinfo/{}", buffer.as_raw_fd());
        Holders::read(&std::fs::read_to_string(info)?)
            .context("this kernel does not tell who shares a buffer")
    }

    /// Have reads of `size` bytes at `addr` give zeros and writes go nowhere, as with
    /// the parts of a sparse resource that have no memory.
    pub fn map_sparse(&self, addr: u64, size: u64) -> Result<()> {
        let map = GpuMap {
            addr,
            size,
            offset: 0,
            flags: 1 << 4,
        };
        self.va(0, 1, map)
            .with_context(|| format!("cannot make {addr:#x} sparse"))
    }

    /// Whether there is a context `context`. Asks for its state, which changes nothing.
    pub fn has_context(&self, context: u32) -> Result<bool> {
        let mut ask = [4u32, 0, context, 0];
        let done = self.call(CTX, &mut ask);
        if is_error(&done, libc::EINVAL) {
            return Ok(false);
        }
        done.context("cannot ask for a context")?;
        // Reset, memory lost, guilty, broken memory, reset under way.
        anyhow::ensure!(
            ask[0] & 0b11_0111 == 0,
            "context {context} is lost ({:#x})",
            ask[0]
        );
        Ok(true)
    }

    /// Wait for work `number` of a ring. `None` if no such work was ever given to it,
    /// or if there is no such ring.
    pub fn wait_for(
        &self,
        context: u32,
        (engine, ring): (u32, u32),
        number: u64,
        limit: Duration,
    ) -> Result<Option<bool>> {
        #[repr(C)]
        struct Wait {
            handle: u64,
            timeout: u64,
            engine: u32,
            instance: u32,
            ring: u32,
            context: u32,
        }
        let timeout = if limit.is_zero() { 0 } else { until(limit) };
        let mut wait = Wait {
            handle: number,
            timeout,
            engine,
            instance: 0,
            ring,
            context,
        };
        let done = self.call(WAIT_CS, &mut wait);
        if is_error(&done, libc::EINVAL) {
            return Ok(None);
        }
        done.context("work on the card has failed")?;
        Ok(Some(wait.handle == 0))
    }

    /// The number that the next work of a ring gets. `None` if there is no such ring.
    /// The kernel does not tell it, but refuses to wait for one that is still to come.
    pub fn next_number(&self, context: u32, ring: (u32, u32)) -> Result<Option<u64>> {
        let is_past = |number| {
            Ok::<_, anyhow::Error>(
                self.wait_for(context, ring, number, Duration::ZERO)?
                    .is_some(),
            )
        };
        if !is_past(0)? {
            return Ok(None);
        }
        let mut above = 1u64;
        while is_past(above)? {
            above = above.checked_mul(2).context("a ring has too much work")?;
        }
        let mut below = above / 2;
        while above - below > 1 {
            let middle = below + (above - below) / 2;
            if is_past(middle)? {
                below = middle
            } else {
                above = middle
            }
        }
        Ok(Some(above))
    }

    pub fn sync(&self, handle: u32) -> Result<Option<Sync>> {
        #[repr(C)]
        struct Points {
            handles: u64,
            points: u64,
            count: u32,
            flags: u32,
        }
        let mut points = [0u64; 2];
        for (flags, point) in points.iter_mut().enumerate() {
            let mut ask = Points {
                handles: &raw const handle as u64,
                points: point as *mut u64 as u64,
                count: 1,
                flags: flags as u32,
            };
            let done = self.call(SYNCOBJ_QUERY, &mut ask);
            if is_error(&done, libc::ENOENT) {
                return Ok(None);
            }
            done.context("cannot ask for a syncobj")?;
        }
        let [reached, given] = points;
        if reached != given {
            return Ok(Some(Sync::Pending));
        }
        let mut wait = SyncobjWait {
            handles: &raw const handle as u64,
            count: 1,
            ..SyncobjWait::default()
        };
        let done = self.call(SYNCOBJ_WAIT, &mut wait);
        Ok(Some(match done {
            Ok(()) if reached > 0 => Sync::Point(reached),
            Ok(()) => Sync::Signalled,
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => Sync::Empty,
            Err(error) if error.raw_os_error() == Some(libc::ETIME) => Sync::Pending,
            Err(error) => return Err(error).context("cannot look at a syncobj"),
        }))
    }

    pub fn create_sync(&self, state: Sync) -> Result<u32> {
        let mut create = [0u32, u32::from(state == Sync::Signalled)];
        self.call(SYNCOBJ_CREATE, &mut create)
            .context("cannot make a syncobj")?;
        if let Sync::Point(point) = state {
            self.signal(create[0], point)?;
        }
        Ok(create[0])
    }

    /// Bring a timeline to `point`.
    pub fn signal(&self, handle: u32, point: u64) -> Result<()> {
        #[repr(C)]
        struct Points {
            handles: u64,
            points: u64,
            count: u32,
            flags: u32,
        }
        let mut signal = Points {
            handles: &raw const handle as u64,
            points: &raw const point as u64,
            count: 1,
            flags: 0,
        };
        self.call(SYNCOBJ_TIMELINE_SIGNAL, &mut signal)
            .context("cannot bring a timeline to its point")
    }

    /// A descriptor with which another file of this card gets the same buffer.
    #[cfg(feature = "faults")]
    pub fn share(&self, handle: u32) -> Result<OwnedFd> {
        let mut prime = [handle, (libc::O_CLOEXEC | libc::O_RDWR) as u32, 0];
        self.call(PRIME_HANDLE_TO_FD, &mut prime)
            .context("cannot share a buffer")?;
        // Safety: the kernel has just made this descriptor for us.
        Ok(unsafe { OwnedFd::from_raw_fd(prime[2] as i32) })
    }

    #[cfg(feature = "faults")]
    pub fn take_shared(&self, buffer: &OwnedFd) -> Result<u32> {
        let mut prime = [0, 0, buffer.as_raw_fd() as u32];
        self.call(PRIME_FD_TO_HANDLE, &mut prime)
            .context("cannot take a shared buffer")?;
        Ok(prime[0])
    }

    pub fn share_sync(&self, handle: u32) -> Result<OwnedFd> {
        let mut it = [handle, 0, 0, 0];
        self.call(SYNCOBJ_HANDLE_TO_FD, &mut it)
            .context("cannot share a syncobj")?;
        // Safety: the kernel has just made this descriptor for us.
        Ok(unsafe { OwnedFd::from_raw_fd(it[2] as i32) })
    }

    /// Its new number here, also if it has one already.
    pub fn take_sync(&self, sync: &OwnedFd) -> Result<u32> {
        let mut it = [0, 0, sync.as_raw_fd() as u32, 0];
        self.call(SYNCOBJ_FD_TO_HANDLE, &mut it)
            .context("cannot take a shared syncobj")?;
        Ok(it[0])
    }

    /// Twice if need be, as with a buffer.
    pub fn destroy_sync(&self, handle: u32) {
        let destroy = || self.call(SYNCOBJ_DESTROY, &mut [handle, 0]);
        let _ = destroy().or_else(|_| destroy());
    }

    fn info<T>(&self, query: u32, engine: u32, to: &mut T) -> std::io::Result<()> {
        #[repr(C)]
        struct Info {
            to: u64,
            size: u32,
            query: u32,
            engine: u32,
            unused: [u32; 3],
        }
        self.call(
            INFO,
            &mut Info {
                to: to as *mut T as u64,
                size: size_of::<T>() as u32,
                query,
                engine,
                unused: [0; 3],
            },
        )
    }

    /// The version of the card's copy engine.
    pub fn copy_engine(&self) -> Result<u32> {
        // Major and minor version, capabilities, two alignments, rings, two more.
        let mut engine = [0u32; 10];
        self.info(2, DMA, &mut engine)
            .context("cannot ask for the copy engine")?;
        if engine[6] == 0 {
            bail!("this graphics card has no copy engine");
        }
        Ok(engine[0])
    }

    pub fn context(&self) -> Result<u32> {
        self.context_with(0).context("cannot use the copy engine")
    }

    /// A context with a priority, of which 0 is the ordinary one.
    pub fn context_with(&self, priority: i32) -> Result<u32> {
        let mut context = [1u32, 0, 0, priority as u32];
        self.call(CTX, &mut context)
            .context("cannot make a context on the card")?;
        Ok(context[0])
    }

    /// Bytes of the card's memory, and of the part that the processor sees.
    pub fn memory(&self) -> Result<[u64; 2]> {
        let mut memory = [0u64; 12];
        self.info(0x19, 0, &mut memory)
            .context("cannot ask how much graphics memory there is")?;
        Ok([memory[0], memory[4]])
    }

    /// All that the driver says about the card, as it is.
    pub fn about(&self) -> Result<[u64; 128]> {
        let mut about = [0u64; 128];
        self.info(0x16, 0, &mut about)
            .context("cannot ask about the card")?;
        Ok(about)
    }

    /// Twice if need be: one that is left behind in a game counts as the game's from then on.
    pub fn free_context(&self, context: u32) {
        let free = || self.call(CTX, &mut [2, 0, context, 0]);
        let _ = free().or_else(|_| free());
    }

    /// Have the copy engine run `bytes` of commands at `addr`, with `buffers` at
    /// hand, and wait for it.
    pub fn run(&self, context: u32, addr: u64, bytes: u32, buffers: &[u32]) -> Result<()> {
        let number = self.submit(context, (DMA, 0), addr, bytes, buffers)?;
        match self.wait_for(context, (DMA, 0), number, Duration::from_secs(10))? {
            Some(true) => Ok(()),
            _ => bail!("a copy did not end within 10 seconds"),
        }
    }

    /// Give `bytes` of commands at `addr` to a ring. The answer is the number of
    /// that work.
    pub fn submit(
        &self,
        context: u32,
        (engine, ring): (u32, u32),
        addr: u64,
        bytes: u32,
        buffers: &[u32],
    ) -> Result<u64> {
        #[repr(C)]
        struct List {
            operation: u32,
            handle: u32,
            count: u32,
            entry_size: u32,
            entries: u64,
        }
        #[repr(C)]
        struct Chunk {
            id: u32,
            words: u32,
            data: u64,
        }
        #[repr(C)]
        struct Submit {
            context: u32,
            list: u32,
            count: u32,
            flags: u32,
            chunks: u64,
        }
        let entries: Vec<[u32; 2]> = buffers.iter().map(|handle| [*handle, 0]).collect();
        let list = List {
            operation: !0,
            handle: !0,
            count: entries.len() as u32,
            entry_size: 8,
            entries: entries.as_ptr() as u64,
        };
        let ib = Ib {
            pad: 0,
            flags: 0,
            addr,
            bytes,
            engine,
            instance: 0,
            ring,
        };
        let chunks = [
            Chunk {
                id: 6,
                words: (size_of::<List>() / 4) as u32,
                data: &list as *const List as u64,
            },
            Chunk {
                id: 1,
                words: (size_of::<Ib>() / 4) as u32,
                data: &ib as *const Ib as u64,
            },
        ];
        let pointers = [
            &chunks[0] as *const Chunk as u64,
            &chunks[1] as *const Chunk as u64,
        ];
        let mut submit = Submit {
            context,
            list: 0,
            count: 2,
            flags: 0,
            chunks: pointers.as_ptr() as u64,
        };
        let done = self.call(CS, &mut submit);
        self.leave();
        done.context("the copy engine did not take a copy")?;
        // The number of the work comes back in the first eight bytes.
        Ok(u64::from(submit.context) | u64::from(submit.list) << 32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_gets_the_upper_bits_that_an_older_kernel_leaves_out() {
        let half = UpperHalf {
            from: 1 << 47,
            bits: 0xffff_8000_0000_0000,
        };
        for (told, whole) in [
            (0x2_0000_0000, 0x2_0000_0000),
            (0x7fff_ffff_f000, 0x7fff_ffff_f000),
            (0x8000_0000_0000, 0xffff_8000_0000_0000),
            (0x8001_0000_0000, 0xffff_8001_0000_0000),
            (0xffff_8001_0000_0000, 0xffff_8001_0000_0000),
        ] {
            assert_eq!(half.whole(told), whole, "{told:#x}");
        }
        // A card with 57 bits, and one that has only the lower half.
        let (from, bits) = (1 << 56, 0xff00_0000_0000_0000);
        let large = UpperHalf { from, bits };
        assert_eq!(large.whole(0x8000_0000_0000), 0x8000_0000_0000);
        assert_eq!(large.whole(1 << 56), 0xff00_0000_0000_0000);
        let bits = 0;
        assert_eq!(UpperHalf { from, bits }.whole(1 << 56), 1 << 56);
    }
}
