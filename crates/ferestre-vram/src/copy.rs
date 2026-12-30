//! Copying buffers to the file and back with the card's copy engine.

use crate::card::{Card, GpuMap, DCC, EXECUTE, GTT, PAGE, READ, WRITE};
use crate::room::Room;
use crate::store::Store;
use crate::{Buffer, Client};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Where the content of buffers goes and comes from. Each piece is written once, and read
/// as it was written: by its place, which is nothing but its name. Whoever has them
/// encrypts them.
pub trait Pieces: Sync {
    fn write(&self, at: u64, content: &mut [u8]) -> Result<()>;
    fn read(&self, at: u64, content: &mut [u8]) -> Result<()>;
}

impl Pieces for Store {
    fn write(&self, at: u64, content: &mut [u8]) -> Result<()> {
        Store::write(self, at, content)
    }

    fn read(&self, at: u64, content: &mut [u8]) -> Result<()> {
        Store::read(self, at, content)
    }
}

/// For the little that is tried out first.
#[derive(Default)]
pub struct InMemory(Mutex<BTreeMap<u64, Vec<u8>>>);

impl Pieces for InMemory {
    fn write(&self, at: u64, content: &mut [u8]) -> Result<()> {
        let mut all = self.0.lock().expect("nobody panics with it");
        all.insert(at, content.to_vec());
        Ok(())
    }

    fn read(&self, at: u64, content: &mut [u8]) -> Result<()> {
        let all = self.0.lock().expect("nobody panics with it");
        let piece = all.get(&at).context("there is nothing at this place")?;
        ensure!(piece.len() == content.len(), "a piece has another size");
        content.copy_from_slice(piece);
        Ok(())
    }
}

/// Copies on the way at once, so that the card and the disk work at the same
/// time, and the size of one. This is all the memory that a move needs.
const SLOTS: usize = 4;
const SLOT: u64 = 32 << 20;
pub const MEMORY: u64 = SLOTS as u64 * SLOT;
/// Buffers in one copy, at most.
const PIECES: usize = 2048;
const COMMANDS: u64 = 128 << 10;
/// A part of a buffer.
#[derive(Debug, PartialEq)]
struct Piece {
    buffer: usize,
    at: u64,
    size: u64,
}

/// What is copied at once, and its place in the file.
#[derive(Debug)]
struct Chunk {
    file: u64,
    size: u64,
    pieces: Vec<Piece>,
}

/// Cut buffers of these sizes into chunks, one after the other from `file` on.
fn chunks(sizes: &[u64], file: u64) -> Vec<Chunk> {
    let empty = |file| Chunk {
        file,
        size: 0,
        pieces: Vec::new(),
    };
    let mut all = vec![empty(file)];
    for (buffer, &whole) in sizes.iter().enumerate() {
        let mut at = 0;
        while at < whole {
            let mut last = all.pop().expect("there is always one");
            if last.size == SLOT || last.pieces.len() == PIECES {
                let next = empty(last.file + last.size);
                all.push(last);
                last = next;
            }
            let size = (whole - at).min(SLOT - last.size);
            last.pieces.push(Piece { buffer, at, size });
            last.size += size;
            at += size;
            all.push(last);
        }
    }
    all.retain(|chunk| chunk.size > 0);
    all
}

#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    Out,
    In,
}

/// How long it takes to tell how fast a disk is.
const TELLS_AFTER: Duration = Duration::from_secs(2);

/// How a move that must not take longer than `limit` gets on.
pub struct Pace {
    /// When the first piece of it was about to be copied. What the card has to be told before
    /// says nothing about the disk, and takes seconds in a game with ten thousands of buffers.
    began: OnceLock<Instant>,
    limit: Duration,
    total: u64,
    done: AtomicU64,
}

impl Pace {
    pub fn new(total: u64, limit: Duration) -> Pace {
        Pace {
            began: OnceLock::new(),
            limit,
            total,
            done: AtomicU64::new(0),
        }
    }

    pub fn add(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn is_too_slow(&self) -> bool {
        let done = self.done.load(Ordering::Relaxed);
        let began = self.began.get_or_init(Instant::now);
        is_too_slow(began.elapsed(), self.limit, done, self.total)
    }
}

/// Whether `total` bytes will not be moved within `limit`, as fast as `done` of
/// them were in the time that it `took`.
fn is_too_slow(took: Duration, limit: Duration, done: u64, total: u64) -> bool {
    took > limit
        || took > TELLS_AFTER
            && took.as_millis() * u128::from(total) > limit.as_millis() * u128::from(done)
}

struct Engine {
    context: u32,
    /// The most that one command copies.
    most: u64,
    /// Whether it can read and write packed pictures (RX 9000).
    packs: bool,
}

/// Remove what a copy that was cut short has left in the address space of a game that
/// stands still: all that is neither the game's now nor is to be brought back. What was mapped of
/// a buffer goes with that one.
pub fn clear(card: &Card, client: &Client) -> Result<()> {
    let Some(stay) = &client.stay else {
        return Ok(());
    };
    let moved = client.buffers.iter().map(|it| it.handle);
    let known: HashSet<u32> = stay.iter().copied().chain(moved).collect();
    for entry in card.buffers()? {
        if !known.contains(&entry.handle) {
            card.close(entry.handle);
        }
    }
    Ok(())
}

/// The addresses that nothing has in the address space of `card`, where `buffers` are or
/// will be.
fn room(card: &Card, buffers: &[Buffer]) -> Result<Room> {
    let known: HashSet<u32> = buffers.iter().map(|it| it.handle).collect();
    let mut taken: Vec<_> = buffers.iter().flat_map(|it| &it.maps).copied().collect();
    for entry in card.buffers()? {
        if !known.contains(&entry.handle) {
            // Where this one is unknown, the kernel refuses its place.
            taken.extend(card.gpu_maps(entry.handle).unwrap_or_default());
        }
    }
    let taken = taken
        .iter()
        .map(|it| it.addr..it.addr.saturating_add(it.size))
        .collect();
    Ok(Room::new(&card.addresses()?, taken))
}

/// Map all of a buffer where there is room. Returns where.
fn map(card: &Card, room: &mut Room, handle: u32, size: u64, access: u32) -> Result<u64> {
    room.place(size, |addr| {
        match card.map(handle, whole(addr, size, access)) {
            Err(error) if is_invalid(&error) => Ok(false),
            done => done.map(|()| true),
        }
    })
}

/// Map all of a buffer where the game that has `card` has nothing: neither one of `buffers`,
/// nor anything that the kernel does not tell of. Returns where.
pub fn map_apart(
    card: &Card,
    buffers: &[Buffer],
    handle: u32,
    size: u64,
    access: u32,
) -> Result<u64> {
    map(card, &mut room(card, buffers)?, handle, size, access)
}

fn is_invalid(error: &anyhow::Error) -> bool {
    let error = error.downcast_ref::<std::io::Error>();
    error.is_some_and(|it| it.kind() == ErrorKind::InvalidInput)
}

/// Copy all of `buffers` to their place in the file, which starts at `file`, or
/// back from there. It is given up if that is too slow for `pace`.
pub fn all(
    card: &Card,
    buffers: &[Buffer],
    file: u64,
    store: &dyn Pieces,
    way: Way,
    pace: Option<&Pace>,
) -> Result<()> {
    if buffers.is_empty() {
        return Ok(());
    }
    let sizes: Vec<u64> = buffers.iter().map(|buffer| buffer.size).collect();
    let mut room = room(card, buffers)?;
    let mut mapped = Vec::new();
    let version = card.copy_engine()?;
    // Before the RX 5000 the commands are others.
    if version < 5 {
        bail!("this graphics card is too old");
    }
    let engine = Engine {
        context: card.context()?,
        most: if version >= 6 { 1 << 30 } else { 1 << 21 },
        packs: version >= 7,
    };
    let result = (|| {
        let mut slots = Vec::new();
        for _ in 0..SLOTS {
            slots.push(Slot::new(card, &mut room)?);
        }
        let mut addresses = vec![0; buffers.len()];
        // The big ones first, while there is room for them.
        let mut order: Vec<usize> = (0..buffers.len()).collect();
        order.sort_by_key(|at| Reverse(sizes[*at]));
        for at in order {
            let (handle, size) = (buffers[at].handle, sizes[at]);
            addresses[at] = map(card, &mut room, handle, size, READ | WRITE)?;
            mapped.push((handle, addresses[at], size));
        }
        let chunks = chunks(&sizes, file);
        let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
        let work = |slot: &mut Slot| -> Result<()> {
            while !failed.load(Ordering::Relaxed) {
                let Some(chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) else {
                    break;
                };
                let moved = match way {
                    _ if pace.is_some_and(Pace::is_too_slow) => {
                        Err(anyhow!("the disk is too slow for it"))
                    }
                    Way::Out => slot
                        .copy(&engine, chunk, buffers, &addresses, way)
                        .and_then(|()| store.write(chunk.file, slot.content(chunk.size))),
                    Way::In => store
                        .read(chunk.file, slot.content(chunk.size))
                        .and_then(|()| slot.copy(&engine, chunk, buffers, &addresses, way)),
                };
                moved.inspect_err(|_| failed.store(true, Ordering::Relaxed))?;
                if let Some(pace) = pace {
                    pace.add(chunk.size);
                }
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            let running: Vec<_> = slots
                .iter_mut()
                .map(|slot| scope.spawn(|| work(slot)))
                .collect();
            running
                .into_iter()
                .map(|thread| thread.join().expect("a copy does not panic"))
                .collect::<Vec<_>>()
        })
        .into_iter()
        .collect()
    })();
    // Only those: where one was refused, the game may have the same buffer.
    for (handle, addr, size) in mapped {
        card.unmap(handle, addr, size);
    }
    card.free_context(engine.context);
    card.leave();
    result
}

/// Whether the kernel has shut the address space of `card`, a game's, for good:
/// see [`Card::leave`]. It refuses all work there then.
pub fn is_shut(card: &Card, client: &Client) -> Result<bool> {
    // Nobody has changed anything there.
    if client.buffers.is_empty() {
        return Ok(false);
    }
    clear(card, client)?;
    let mut room = room(card, &client.buffers)?;
    let context = card.context()?;
    let done = Slot::new(card, &mut room).and_then(|slot| {
        // Zeros, which do nothing.
        match card.run(context, slot.commands_at, 32, &slot.handles) {
            Err(error) if is_invalid(&error) => Ok(true),
            done => done.map(|()| false),
        }
    });
    card.free_context(context);
    card.leave();
    done
}

fn whole(addr: u64, size: u64, access: u32) -> GpuMap {
    GpuMap {
        addr,
        size,
        offset: 0,
        flags: access.into(),
    }
}

/// Memory of ours that the GPU can use, and room for the commands of a copy.
struct Slot<'a> {
    card: &'a Card,
    memory: Mapping,
    commands: Option<Mapping>,
    handles: Vec<u32>,
    memory_at: u64,
    commands_at: u64,
}

pub struct Mapping(*mut u8, u64);
// Safety: it is only used by whoever has it.
unsafe impl Send for Mapping {}

impl Mapping {
    pub fn new(size: u64, flags: i32, fd: i32, offset: u64) -> Result<Mapping> {
        crate::faults::pass()?;
        let access = libc::PROT_READ | libc::PROT_WRITE;
        // Safety: a new mapping, wherever there is room.
        let at = unsafe {
            let none = std::ptr::null_mut();
            libc::mmap(none, size as usize, access, flags, fd, offset as i64)
        };
        if at == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error()).context("no memory for the copy");
        }
        Ok(Mapping(at.cast(), size))
    }

    /// Its first `size` bytes, where nothing else changes them meanwhile.
    pub fn content(&mut self, size: u64) -> &mut [u8] {
        assert!(size <= self.1);
        // Safety: ours, this long, and borrowed for as long as the bytes are.
        unsafe { std::slice::from_raw_parts_mut(self.0, size as usize) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // Safety: made in `new`, and nothing refers to it any more.
        unsafe { libc::munmap(self.0.cast(), self.1 as usize) };
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        for handle in &self.handles {
            self.card.close(*handle);
        }
    }
}

impl<'a> Slot<'a> {
    fn new(card: &'a Card, room: &mut Room) -> Result<Slot<'a>> {
        let private = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE;
        let mut slot = Slot {
            card,
            memory: Mapping::new(SLOT, private, -1, 0)?,
            commands: None,
            handles: Vec::new(),
            memory_at: 0,
            commands_at: 0,
        };
        let lent = card.lend(slot.memory.0, SLOT)?;
        slot.handles.push(lent);
        slot.memory_at = map(card, room, lent, SLOT, READ | WRITE)?;
        let commands = card.create(COMMANDS, PAGE, GTT, 0)?;
        slot.handles.push(commands);
        slot.commands_at = map(card, room, commands, COMMANDS, READ | EXECUTE)?;
        let offset = card.mmap_offset(commands)?;
        slot.commands = Some(Mapping::new(COMMANDS, libc::MAP_SHARED, card.fd(), offset)?);
        Ok(slot)
    }

    fn content(&mut self, size: u64) -> &mut [u8] {
        // The GPU is done with it when a copy ends.
        self.memory.content(size)
    }

    fn copy(
        &self,
        engine: &Engine,
        chunk: &Chunk,
        buffers: &[Buffer],
        addresses: &[u64],
        way: Way,
    ) -> Result<()> {
        let mut commands = Vec::new();
        let mut handles = self.handles.clone();
        let mut memory = self.memory_at;
        for piece in &chunk.pieces {
            let buffer = &buffers[piece.buffer];
            let card = addresses[piece.buffer] + piece.at;
            let packed = engine.packs && buffer.flags & DCC != 0;
            let packed = packed.then(|| packing(buffer.metadata.tiling, way));
            let (from, to) = match way {
                Way::Out => (card, memory),
                Way::In => (memory, card),
            };
            copy_command(&mut commands, engine.most, from, to, piece.size, packed);
            memory += piece.size;
            // The kernel has those that are always there at hand anyway.
            if buffer.flags & crate::card::ALWAYS_VALID == 0 {
                handles.push(buffer.handle);
            }
        }
        // It takes eight words at a time. Zero does nothing.
        commands.resize(commands.len().next_multiple_of(8), 0);
        let to = self.commands.as_ref().context("a slot without commands")?;
        let bytes = commands.len() * 4;
        if bytes as u64 > to.1 {
            bail!("too many commands for a copy");
        }
        // Safety: checked to fit, and the GPU does not read it before `run`.
        unsafe { std::ptr::copy_nonoverlapping(commands.as_ptr(), to.0.cast(), commands.len()) };
        self.card
            .run(engine.context, self.commands_at, bytes as u32, &handles)
    }
}

/// The commands of one copy, as Mesa (`ac_emit_sdma_copy_linear`) and the
/// kernel (`sdma_v7_0_emit_copy_buffer`) write them.
fn copy_command(
    to_engine: &mut Vec<u32>,
    most: u64,
    mut from: u64,
    mut to: u64,
    mut size: u64,
    packed: Option<u32>,
) {
    while size > 0 {
        let now = size.min(most);
        to_engine.extend([
            1 | if packed.is_some() { 1 << 19 } else { 0 },
            now as u32 - 1,
            0,
            from as u32,
            (from >> 32) as u32,
            to as u32,
            (to >> 32) as u32,
        ]);
        to_engine.extend(packed);
        from += now;
        to += now;
        size -= now;
    }
}

/// Read a packed picture unpacked, and pack it again on the way in, as the
/// kernel does when it moves one.
fn packing(tiling: u64, way: Way) -> u32 {
    let field = |shift: u32, mask: u64| (tiling >> shift & mask) as u32;
    let how = match way {
        Way::Out => 2 << 16,
        Way::In => {
            let write = if field(14, 1) == 1 { 2 } else { 1 };
            field(8, 0x3f) | field(5, 7) << 9 | write << 18 | field(3, 3) << 24
        }
    };
    1 << 26 | how
}

/// Fill `buffers`, which are ours, copy them out, have `restore` bring them back,
/// and look at what comes out.
pub fn try_out(
    card: &Card,
    buffers: &[Buffer],
    store: &dyn Pieces,
    restore: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let map = |buffer: &Buffer| {
        let offset = card.mmap_offset(buffer.handle)?;
        Mapping::new(buffer.size, libc::MAP_SHARED, card.fd(), offset)
    };
    let words = |map: &Mapping| (map.0.cast::<u32>(), map.1 as usize / 4);
    let value = |which: usize, at: usize| (at as u32 ^ which as u32).wrapping_mul(0x9e37_79b9);
    for (which, buffer) in buffers.iter().enumerate() {
        let map = map(buffer)?;
        let (at, count) = words(&map);
        // Safety: within the mapping, which only this uses.
        (0..count).for_each(|word| unsafe { at.add(word).write_volatile(value(which, word)) });
    }
    all(card, buffers, 0, store, Way::Out, None)?;
    restore()?;
    for (which, buffer) in buffers.iter().enumerate() {
        let map = map(buffer)?;
        let (at, count) = words(&map);
        // Safety: as above.
        if !(0..count).all(|word| unsafe { at.add(word).read_volatile() } == value(which, word)) {
            bail!("a copy on this graphics card came out wrong");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_hold_every_byte_once_and_in_order() {
        let sizes = [4096, SLOT * 2 + 4096, 8192, SLOT - 4096];
        let chunks = chunks(&sizes, 1 << 30);
        let mut file = 1 << 30;
        let mut done = [0; 4];
        for chunk in &chunks {
            assert_eq!(chunk.file, file);
            assert!(chunk.size <= SLOT);
            assert_eq!(
                chunk.size,
                chunk.pieces.iter().map(|it| it.size).sum::<u64>()
            );
            for piece in &chunk.pieces {
                assert_eq!(done[piece.buffer], piece.at);
                done[piece.buffer] += piece.size;
            }
            file += chunk.size;
        }
        assert_eq!(done, sizes);
        let small = super::chunks(&[4096; PIECES + 1], 0);
        assert_eq!(small.len(), 2);
        assert!(super::chunks(&[], 0).is_empty());
    }

    #[test]
    fn a_disk_that_is_too_slow_is_given_up_early() {
        let of = |millis, done| {
            let took = Duration::from_millis(millis);
            is_too_slow(took, Duration::from_secs(20), done, 5000)
        };
        // Too soon to tell.
        assert!(!of(1900, 0));
        // 5000 in 16 seconds, and in 40.
        assert!(!of(2100, 656));
        assert!(of(2100, 262));
        assert!(of(20_001, 4999));
    }

    #[test]
    fn the_commands_of_the_fullest_chunk_fit() {
        // Many small buffers, and the engine that copies the least at a time.
        let most = PIECES as u64 + SLOT / (1 << 21);
        assert!(most * 8 * 4 <= COMMANDS);
    }

    #[test]
    fn a_large_copy_is_split() {
        let mut commands = Vec::new();
        copy_command(
            &mut commands,
            1 << 21,
            0x1_0000_0000,
            0,
            (1 << 21) + 4096,
            None,
        );
        assert_eq!(commands.len(), 14);
        assert_eq!(commands[1], (1 << 21) - 1);
        assert_eq!(commands[8], 4095);
        assert_eq!((commands[10], commands[11]), (1 << 21, 1));
        assert_eq!(commands[12], 1 << 21);
    }
}
