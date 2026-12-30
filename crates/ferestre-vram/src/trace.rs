//! Stopping a game's processes from outside, and having one of their threads
//! make a system call.
//!
//! The kernel ties all of this to one thread of ours, the tracer. When that
//! ends, however it ends, everything it holds goes on by itself.

use crate::faults;
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::arch::global_asm;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::io::Error;
use std::path::Path;
use std::time::{Duration, Instant};

const EVENT_STOP: i32 = 128;
/// At the beginning and the end of a system call.
const CALL_STOP: i32 = libc::SIGTRAP | 0x80;
const O_TRACESYSGOOD: usize = 1;
const O_EXITKILL: usize = 1 << 20;
const GETSIGMASK: u32 = 0x420a;
const SETSIGMASK: u32 = 0x420b;
const SET_DISPATCH: u32 = 0x4210;
const GET_DISPATCH: u32 = 0x4211;
const GET_RSEQ: u32 = 0x420f;
/// Of `io_uring_register`: to say what a ring can do, and that the ring is meant by its place
/// in the thread's own list.
const PROBE: u64 = 8;
const OF_THE_THREAD: u64 = 1 << 31;
/// How long a thread may take to stop: one can be in the middle of reading.
const STOPS_WITHIN: Duration = Duration::from_secs(5);
/// The same where the game would not go on right otherwise: a computer without free memory
/// can stand still for that long.
const STOPS_AT_LAST: Duration = Duration::from_secs(60);
/// Until then it is not worth sleeping.
const SOON: Duration = Duration::from_micros(300);
/// How long one may take to its next system call, when it is about to map a
/// buffer, and to all those before it that ask for more. That takes microseconds.
const CALLS_WITHIN: Duration = Duration::from_secs(1);
/// How long one may take for all the calls that it is asked for. Thousands take
/// milliseconds, and to give gigabytes back takes a second.
const MAPS_WITHIN: Duration = Duration::from_secs(20);
const PAGE: usize = 4096;
/// How far up its stack a thread's place for the driver's answer can be.
const STACK: usize = 4 << 10;
/// What a function may use below the stack's end.
const RED_ZONE: u64 = 128;
/// As much as the kernel puts on a stack to have a signal handled, on any processor.
const FRAME: u64 = 16 << 10;

type Registers = libc::user_regs_struct;

/// A system call for a thread of the game: its number, what it has to give, and its
/// arguments.
pub type Call = [u64; 8];

// What a thread of the game runs for `Caller::make_all`, from a page of its own:
// one system call after the other. To stop it for each would take seconds in a big
// game, and a program that watches for attacks reports each time.
// rbx is the next one, a `Call`, r12 the end of the list, and at r13 it says
// that it is done, how far it came, and what the last call gave.
global_asm!(
    ".pushsection .rodata",
    ".globl ferestre_vram_make_all, ferestre_vram_make_all_end",
    "ferestre_vram_make_all:",
    "2: cmp rbx, r12",
    "je 3f",
    "mov rax, [rbx]",
    "mov rdi, [rbx + 16]",
    "mov rsi, [rbx + 24]",
    "mov rdx, [rbx + 32]",
    "mov r10, [rbx + 40]",
    "mov r8, [rbx + 48]",
    "mov r9, [rbx + 56]",
    "syscall",
    "mov [r13 + 16], rax",
    "cmp rax, [rbx + 8]",
    "jne 3f",
    "add rbx, 64",
    "jmp 2b",
    "3: mov [r13 + 8], rbx",
    "mov qword ptr [r13], 1",
    // Wait for nothing, until it is stopped.
    "4: xor edi, edi",
    "xor esi, esi",
    "xor edx, edx",
    "xor r10d, r10d",
    "mov eax, {ppoll}",
    "syscall",
    "jmp 4b",
    "ferestre_vram_make_all_end:",
    ".popsection",
    ppoll = const libc::SYS_ppoll,
);

unsafe extern "C" {
    static ferestre_vram_make_all: u8;
    static ferestre_vram_make_all_end: u8;
}

fn make_all_code() -> &'static [u8] {
    let (from, to) = (
        &raw const ferestre_vram_make_all,
        &raw const ferestre_vram_make_all_end,
    );
    // Safety: the two are the ends of what is written above.
    unsafe { std::slice::from_raw_parts(from, to.offset_from(from) as usize) }
}

fn ptrace(request: u32, tid: i32, at: usize, data: usize) -> std::io::Result<i64> {
    // Safety: whoever passes an address has a value there of the size that the
    // request asks for.
    let done = unsafe { libc::ptrace(request, tid, at, data) };
    if done == -1 {
        return Err(Error::last_os_error());
    }
    Ok(done)
}

fn registers(tid: i32) -> Result<Registers> {
    // Safety: only numbers, for which zero is a value.
    let mut registers: Registers = unsafe { std::mem::zeroed() };
    ptrace(libc::PTRACE_GETREGS, tid, 0, &raw mut registers as usize)
        .context("cannot read a thread's registers")?;
    Ok(registers)
}

fn set_registers(tid: i32, registers: &Registers) -> Result<()> {
    ptrace(
        libc::PTRACE_SETREGS,
        tid,
        0,
        registers as *const Registers as usize,
    )
    .context("cannot write a thread's registers")?;
    Ok(())
}

/// Whether a thread has stopped or ended, and how.
fn look(tid: i32) -> Result<Option<i32>> {
    let mut status = 0;
    // Safety: it only writes to `status`.
    match unsafe { libc::waitpid(tid, &mut status, libc::__WALL | libc::WNOHANG) } {
        0 => Ok(None),
        -1 => Err(Error::last_os_error()).context("a thread of the game is gone"),
        _ => Ok(Some(status)),
    }
}

/// The next stop of a thread, or its end.
fn wait(tid: i32, limit: Duration) -> Result<i32> {
    let began = Instant::now();
    loop {
        match look(tid)? {
            Some(status) => return Ok(status),
            // Mostly it takes some microseconds.
            None if began.elapsed() < SOON => std::hint::spin_loop(),
            None if began.elapsed() < limit => std::thread::sleep(Duration::from_micros(200)),
            None => bail!("a thread of the game does not stop"),
        }
    }
}

/// Whether a thread has ended, or does so in a moment.
fn ends(pid: i32, tid: i32) -> bool {
    let end = Instant::now() + Duration::from_millis(20);
    loop {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/stat"));
        let stat = stat.unwrap_or_default();
        match stat.rsplit_once(") ").and_then(|it| it.1.chars().next()) {
            None | Some('Z' | 'X') => return true,
            Some(_) if Instant::now() > end => return false,
            Some(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

/// A process with all its threads stopped.
pub struct Traced {
    pub pid: i32,
    tids: Vec<i32>,
    /// See [`system_call_at`]. To look for it takes a while with many mappings.
    call_at: OnceCell<u64>,
    has_used_io_uring: OnceCell<bool>,
}

impl Traced {
    /// Stop every thread, also those that appear meanwhile. No signal reaches
    /// the program, and an interrupted system call goes on afterwards, as with
    /// a frozen control group.
    pub fn stop(pid: i32) -> Result<Traced> {
        let mut traced = Traced {
            pid,
            tids: Vec::new(),
            call_at: OnceCell::new(),
            has_used_io_uring: OnceCell::new(),
        };
        loop {
            let mut new = Vec::new();
            let tasks = std::fs::read_dir(format!("/proc/{pid}/task"));
            // None for a process that has gone.
            for task in tasks.into_iter().flatten().flatten() {
                let tid = task.file_name().to_string_lossy().parse()?;
                if traced.tids.contains(&tid) {
                    continue;
                }
                faults::pass()?;
                match ptrace(libc::PTRACE_SEIZE, tid, 0, O_TRACESYSGOOD) {
                    Err(error) if error.raw_os_error() == Some(libc::ESRCH) => continue,
                    // The kernel does not let go of one that is just ending either.
                    Err(error) if error.raw_os_error() == Some(libc::EPERM) && ends(pid, tid) => {
                        continue
                    }
                    seized => seized.context("the system does not let us stop the game")?,
                };
                // Fails only for one that has just ended, which `wait` tells.
                let _ = ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0);
                new.push(tid);
            }
            if new.is_empty() {
                return Ok(traced);
            }
            for tid in new {
                if stand_still(tid)? {
                    traced.tids.push(tid);
                }
            }
        }
    }

    /// Whether all of its threads are held, also after one of them was let go on for a moment.
    pub fn is_whole(&self) -> bool {
        let tasks = std::fs::read_dir(format!("/proc/{}/task", self.pid));
        let tasks = tasks.into_iter().flatten().flatten();
        let mut tids = tasks.filter_map(|it| it.file_name().to_str()?.parse::<i32>().ok());
        tids.all(|tid| self.tids.contains(&tid) || ends(self.pid, tid))
    }

    /// Whether the game is to be ended should our own end come: while it would
    /// not find its graphics memory.
    pub fn end_with_us(&self, on: bool) -> Result<()> {
        faults::pass()?;
        let options = O_TRACESYSGOOD | if on { O_EXITKILL } else { 0 };
        for tid in &self.tids {
            ptrace(libc::PTRACE_SETOPTIONS, *tid, 0, options)
                .context("a thread of the game is gone")?;
        }
        Ok(())
    }

    /// A thread that has just asked where a buffer is to be mapped would map it
    /// there, which is another place once the buffer was made again. Such an
    /// answer is in a register or near the end of the stack, though it can also
    /// be there from long ago. So have each thread that has one of `answers` go
    /// on to its next system call that does not ask for another. Says whether
    /// any did.
    pub fn finish_mapping(&self, answers: &HashSet<u64>) -> Result<bool> {
        faults::pass()?;
        let mut any = false;
        for &tid in &self.tids {
            let regs = registers(tid)?;
            // The system call that it is in or has just left, if any.
            let call = regs.orig_rax as i64;
            if call >= 0 && call != libc::SYS_ioctl && call != libc::SYS_mmap {
                continue;
            }
            #[rustfmt::skip]
            let held = [
                regs.rax, regs.rbx, regs.rcx, regs.rdx, regs.rsi, regs.rdi, regs.rbp, regs.r8,
                regs.r9, regs.r10, regs.r11, regs.r12, regs.r13, regs.r14, regs.r15,
            ];
            let stack = read(self.pid, regs.rsp.saturating_sub(RED_ZONE) & !7, STACK);
            if held.iter().chain(&stack).any(|it| answers.contains(it)) {
                any = true;
                let end = Instant::now() + CALLS_WITHIN;
                while next_call_asks(tid)? {
                    // One could do nothing else for ever.
                    ensure!(Instant::now() < end, "the game is busy");
                }
            }
        }
        Ok(any)
    }

    /// A thread that waits in the driver with a limit has that on the computer's clock,
    /// which is another one after a restart. Move the limits of those that will begin
    /// such a call again on one of `cards` by `by` nanoseconds.
    pub fn move_limits(&self, cards: &[i32], by: i64) -> Result<usize> {
        let mut count = 0;
        for &tid in &self.tids {
            let regs = registers(tid)?;
            if regs.rax as i64 != libc::SYS_ioctl
                || read_bytes(self.pid, regs.rip, 2) != [0x0f, 0x05]
                || !cards.contains(&(regs.rdi as i32))
            {
                continue;
            }
            let Some(at) = limit_of(regs.rsi) else {
                continue;
            };
            let Some(&was) = read(self.pid, regs.rdx + at, 8).first() else {
                continue;
            };
            let was = was as i64;
            if was > 0 && was != i64::MAX {
                let now = was.saturating_add(by).max(1);
                write(self.pid, regs.rdx + at, &now.to_ne_bytes())?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// A thread that can make system calls for us, and its registers: one that is
    /// in a system call or has just left it, if there is any. Another one can be in
    /// the middle of what it must begin again after an interruption (`rseq`), and
    /// the kernel would not see that.
    fn lendable(&self) -> Result<(i32, Registers)> {
        let mut first = None;
        for &tid in &self.tids {
            let regs = registers(tid)?;
            if regs.orig_rax as i64 >= 0 {
                return Ok((tid, regs));
            }
            first.get_or_insert((tid, regs));
        }
        first.context("the game has ended")
    }

    /// Have a thread of the process make system calls, as `work` asks for them.
    pub fn borrow<T>(&self, work: impl FnOnce(&Caller) -> Result<T>) -> Result<T> {
        self.borrow_thread(self.lendable()?, work)
    }

    /// The same with this thread, which has these registers.
    fn borrow_thread<T>(
        &self,
        (tid, saved): (i32, Registers),
        work: impl FnOnce(&Caller) -> Result<T>,
    ) -> Result<T> {
        faults::pass()?;
        let call_at = match self.call_at.get() {
            Some(at) => *at,
            None => {
                let at = system_call_at(self.pid)?;
                *self.call_at.get_or_init(|| at)
            }
        };
        let mut mask = 0u64;
        ptrace(GETSIGMASK, tid, 8, &raw mut mask as usize)
            .context("cannot read a thread's signals")?;
        let mut regs = saved;
        regs.rip = call_at;
        // 64-bit, also for a 32-bit game's thread in a 64-bit Wine.
        regs.cs = 0x33;
        // And do not start the call it was in again, for now.
        regs.orig_rax = !0;
        // Proton has the kernel catch the direct system calls of some games.
        let mut dispatch = [0u64; 4];
        let catches =
            ptrace(GET_DISPATCH, tid, 32, &raw mut dispatch as usize).is_ok() && dispatch[0] != 0;
        let (all, off) = (!0u64, [0u64; 4]);
        ptrace(SETSIGMASK, tid, 8, &raw const all as usize)
            .context("cannot hold a thread's signals")?;
        if catches {
            ptrace(SET_DISPATCH, tid, 32, &raw const off as usize)
                .context("cannot make calls in the game")?;
        }

        let pid = self.pid;
        let result = work(&Caller { pid, tid, regs });

        // With its old registers it is stopped once more where the kernel looks
        // for signals, and goes on from there as if nothing had been.
        let back = || -> Result<()> {
            // It has not stopped again if `work` did not wait for that.
            if registers(tid).is_err() {
                let _ = ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0);
                stand_still_within(tid, STOPS_AT_LAST)?;
            }
            set_registers(tid, &saved)?;
            if catches {
                ptrace(SET_DISPATCH, tid, 32, &raw const dispatch as usize)?;
            }
            ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0)?;
            ptrace(libc::PTRACE_CONT, tid, 0, 0)?;
            let stands = stand_still_within(tid, STOPS_AT_LAST);
            // Also if we did not hear that it stands still: it would get no signals.
            ptrace(SETSIGMASK, tid, 8, &raw const mask as usize)?;
            stands.map(drop)
        };
        back().context("a thread of the game did not stop again")?;
        result
    }

    /// Have the process make `count` calls that do nothing, in the way in which it is made
    /// to give its memory back and to map its buffers. A program can have been forbidden
    /// that, or be at a limit, and must not find out when it depends on it.
    pub fn try_calls(&self, count: usize) -> Result<()> {
        self.borrow(|thread| thread.make_all(&vec![NOTHING; count], &[]))
            .context("the game cannot be made to give its memory back")
    }

    /// Whether any thread has ever used io_uring, with which the kernel may read or write
    /// for the program while that stands still. A ring can be there without a descriptor
    /// and without a mapping, so each thread is asked: the kernel has another
    /// answer for one that has none.
    pub fn has_used_io_uring(&self) -> Result<bool> {
        if let Some(has) = self.has_used_io_uring.get() {
            return Ok(*has);
        }
        let mut has = false;
        for &tid in &self.tids {
            let regs = registers(tid)?;
            ensure!(
                regs.orig_rax as i64 >= 0 || !self.is_in_a_sequence(tid, &regs)?,
                "a thread is in the middle of something"
            );
            // Which calls a ring of the thread's list knows. The place for the answer is none,
            // so nothing is written.
            let ask = [0, PROBE | OF_THE_THREAD, 8, 1, 0, 0];
            let asked = self.borrow_thread((tid, regs), |thread| {
                Ok(thread.call(libc::SYS_io_uring_register, ask))
            })?;
            let says = asked.err().and_then(|it| {
                let error = it.downcast_ref::<Error>()?;
                error.raw_os_error()
            });
            // It has no such list, or the kernel has no io_uring.
            if !matches!(says, Some(libc::EINVAL | libc::ENOSYS)) {
                has = true;
                break;
            }
        }
        Ok(*self.has_used_io_uring.get_or_init(|| has))
    }

    /// Whether a thread is in the middle of what it must begin again after an
    /// interruption (`rseq`), as far as can be told.
    fn is_in_a_sequence(&self, tid: i32, regs: &Registers) -> Result<bool> {
        let Some((at, _)) = rseq(tid)?.filter(|it| it.0 != 0) else {
            return Ok(false);
        };
        // The address of the kernel's `struct rseq_cs`, which stays there for a while after it.
        let Some(&about) = read(self.pid, at + 8, 8).first() else {
            return Ok(true);
        };
        if about == 0 {
            return Ok(false);
        }
        Ok(match read(self.pid, about, 24)[..] {
            [_, from, size] => regs.rip.wrapping_sub(from) < size,
            _ => true,
        })
    }

    /// Where the kernel itself writes to the memory of the threads: the number of the
    /// processor that each runs on, if it asked for that (`rseq`), and what it puts on
    /// the stack to have a signal handled. It can do that before a `SIGSTOP` that waits
    /// takes effect, should we die and somebody thaw the game.
    pub fn written_by_the_kernel(&self) -> Result<Vec<u64>> {
        faults::pass()?;
        let mut all = Vec::new();
        for &tid in &self.tids {
            let stack = registers(tid)?.rsp;
            all.extend((0..=FRAME / 4096).map(|it| stack.saturating_sub(it * 4096)));
        }
        for &tid in &self.tids {
            // It cannot do that at all.
            let Some((at, size)) = rseq(tid)? else {
                return Ok(all);
            };
            if at != 0 {
                all.extend([at, at + size.max(1) - 1]);
            }
        }
        Ok(all)
    }

    /// End the process, and wait until it is gone: while we hold a thread of it, nobody
    /// else hears of its end, and whoever waits for that waits for ever.
    pub fn kill(self) {
        crate::process::send(self.pid, libc::SIGKILL);
        // The first thread is told of last.
        for tid in self.tids.into_iter().rev() {
            while matches!(wait(tid, STOPS_WITHIN), Ok(it) if libc::WIFSTOPPED(it)) {}
        }
    }

    /// Let the process go on, unless its control group is frozen.
    pub fn release(self) {
        for tid in self.tids {
            let _ = ptrace(libc::PTRACE_DETACH, tid, 0, 0);
        }
    }
}

/// Where the argument of a call to the driver has the time until which it waits.
fn limit_of(request: u64) -> Option<u64> {
    let (kind, number) = (request >> 8 & 0xff, request & 0xff);
    match number {
        _ if kind != u64::from(b'd') => None,
        // Syncobjs, a buffer, work.
        0xc3 | 0x47 | 0x49 => Some(8),
        // Timelines, several pieces of work.
        0xca | 0x52 => Some(16),
        _ => None,
    }
}

/// Where a thread has asked the kernel to write its processor's number, and in how many
/// bytes. `None` if this kernel does not say.
fn rseq(tid: i32) -> Result<Option<(u64, u64)>> {
    // As the kernel's `struct ptrace_rseq_configuration`.
    let mut says = [0u64; 3];
    match ptrace(GET_RSEQ, tid, 24, &raw mut says as usize) {
        Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(None),
        done => done.context("cannot look at a thread of the game")?,
    };
    Ok(Some((says[0], says[1] & 0xffff_ffff)))
}

/// Let a thread make its next system call, and stop it after. Whether that asked
/// where a buffer is to be mapped.
fn next_call_asks(tid: i32) -> Result<bool> {
    let mut signal = 0;
    loop {
        ptrace(libc::PTRACE_SYSCALL, tid, 0, signal).context("the game has ended")?;
        let status = wait(tid, CALLS_WITHIN).context("the game is busy")?;
        if !libc::WIFSTOPPED(status) {
            return Ok(false);
        }
        signal = match libc::WSTOPSIG(status) {
            _ if status >> 16 == EVENT_STOP => 0,
            CALL_STOP => break,
            signal => signal as usize,
        };
    }
    let regs = registers(tid)?;
    let _ = ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0);
    ptrace(libc::PTRACE_CONT, tid, 0, 0).context("the game has ended")?;
    let is_there = stand_still(tid)?;
    Ok(is_there && regs.orig_rax as i64 == libc::SYS_ioctl && regs.rsi == crate::card::GEM_MMAP)
}

/// Wait until a thread that was asked to has stopped. Whether it is still there.
fn stand_still(tid: i32) -> Result<bool> {
    stand_still_within(tid, STOPS_WITHIN)
}

fn stand_still_within(tid: i32, limit: Duration) -> Result<bool> {
    loop {
        let status = wait(tid, limit)?;
        if !libc::WIFSTOPPED(status) {
            return Ok(false);
        }
        if status >> 16 == EVENT_STOP {
            return Ok(true);
        }
        // It was about to get a signal: hand that over, and stop it after. Or it is at a
        // system call that we had it make.
        let signal = match libc::WSTOPSIG(status) {
            CALL_STOP => 0,
            signal => signal as usize,
        };
        let _ = ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0);
        let _ = ptrace(libc::PTRACE_CONT, tid, 0, signal);
    }
}

/// Address space with nothing in it.
const EMPTY: i32 = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;

/// A piece of a graphics buffer that a process is to have at an address.
#[derive(Clone, Debug)]
pub struct Piece {
    pub at: u64,
    pub size: u64,
    /// As `mmap` takes it.
    pub access: i32,
    /// The process's descriptor of the device.
    pub fd: i32,
    /// Where the device has the buffer.
    pub buffer: u64,
    /// Where in the buffer the piece begins.
    pub offset: u64,
}

/// A call of `mmap` that names its address.
fn map_call(at: u64, size: u64, access: i32, flags: i32, fd: i32, offset: u64) -> Call {
    let number = libc::SYS_mmap as u64;
    let (access, flags, fd) = (access as u64, flags as u64, fd as u64);
    [number, at, at, size, access, flags, fd, offset]
}

/// The most calls that one piece takes.
pub const CALLS: usize = 2;
/// One that does nothing.
const NOTHING: Call = [libc::SYS_madvise as u64, 0, 0, 0, 0, 0, 0, 0];

/// What maps `pieces`, with free address space at `room` for those that do not begin where
/// their buffer does. What one leaves there is replaced by the next: that has to reach as far,
/// or a program with many would have as many mappings more meanwhile, and may have too many.
fn calls_for(pieces: &[Piece], room: u64) -> Vec<Call> {
    let flags = libc::MAP_FIXED | libc::MAP_SHARED;
    let mut calls = Vec::with_capacity(pieces.len() * CALLS);
    let mut pieces: Vec<_> = pieces.iter().collect();
    pieces.sort_by_key(|it| (it.offset > 0, it.offset + it.size));
    for it in pieces {
        let map = |at, size| map_call(at, size, it.access, flags, it.fd, it.buffer);
        if it.offset == 0 {
            calls.push(map(it.at, it.size));
            continue;
        }
        calls.push(map(room, it.offset + it.size));
        let (number, from) = (libc::SYS_mremap as u64, room + it.offset);
        let how = (libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64;
        calls.push([number, it.at, from, it.size, it.size, how, it.at, 0]);
    }
    calls
}

/// A stopped thread that makes system calls for us.
pub struct Caller {
    pid: i32,
    tid: i32,
    regs: Registers,
}

impl Caller {
    pub fn call(&self, number: i64, arguments: [u64; 6]) -> Result<u64> {
        faults::pass()?;
        let mut regs = self.regs;
        regs.rax = number as u64;
        [regs.rdi, regs.rsi, regs.rdx, regs.r10, regs.r8, regs.r9] = arguments;
        set_registers(self.tid, &regs)?;
        let mut half = 0; // the call's entry, then its end
        while half < 2 {
            ptrace(libc::PTRACE_SYSCALL, self.tid, 0, 0).context("the game has ended")?;
            let status = wait(self.tid, STOPS_WITHIN)?;
            if !libc::WIFSTOPPED(status) {
                bail!("the game has ended");
            }
            if libc::WSTOPSIG(status) == CALL_STOP {
                half += 1;
            } else if status >> 16 != EVENT_STOP {
                bail!("a signal came in between");
            }
        }
        let result = registers(self.tid)?.rax as i64;
        if (-4095..0).contains(&result) {
            return Err(anyhow!(Error::from_raw_os_error(-result as i32)));
        }
        Ok(result as u64)
    }

    /// Have the process open `path` as descriptor `fd` instead of what it had there,
    /// and as each of `others`: one open file for all of them. Each comes with the
    /// flags of `open`.
    pub fn open_as(&self, path: &std::ffi::CStr, all: &[(i32, i32)]) -> Result<()> {
        let access = (libc::PROT_READ | libc::PROT_WRITE) as u64;
        let flags = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u64;
        let area = self.call(libc::SYS_mmap, [0, PAGE as u64, access, flags, !0, 0])?;
        let done = (|| {
            write(self.pid, area, path.to_bytes_with_nul())?;
            let how = all.first().context("no descriptor to open")?.1 | libc::O_CLOEXEC;
            let here = libc::AT_FDCWD as u64;
            let new = self
                .call(libc::SYS_openat, [here, area, how as u64, 0, 0, 0])
                .context("cannot open the card again")?;
            for (fd, flags) in all {
                let keep = (flags & libc::O_CLOEXEC) as u64;
                self.call(libc::SYS_dup3, [new, *fd as u64, keep, 0, 0, 0])
                    .context("cannot put the new file in the place of the old one")?;
            }
            self.call(libc::SYS_close, [new, 0, 0, 0, 0, 0]).map(drop)
        })();
        let away = self.call(libc::SYS_munmap, [area, PAGE as u64, 0, 0, 0, 0]);
        done.and(away.map(drop))
    }

    /// Have it lend memory of its own to the card that it has as `fd`: address, size and
    /// flags as the first time. Gives the buffer's number.
    pub fn lend(&self, fd: i32, [addr, size, how]: [u64; 3]) -> Result<u32> {
        let access = (libc::PROT_READ | libc::PROT_WRITE) as u64;
        // Not where that memory was, if the program has given it back: that would be lent then.
        let area = self.room(PAGE as u64, &[(addr, size)])?;
        let done = (|| {
            self.call(libc::SYS_mprotect, [area, PAGE as u64, access, 0, 0, 0])?;
            // The last one has the flags, and then the number.
            let words = [addr, size, how & 0xffff_ffff].map(u64::to_ne_bytes);
            write(self.pid, area, &words.concat())?;
            let ask = [fd as u64, crate::card::GEM_USERPTR, area, 0, 0, 0];
            self.call(libc::SYS_ioctl, ask)
                .context("cannot lend the game's memory to the card again")?;
            let word = read(self.pid, area + 16, 8);
            Ok((word.first().context("the game has ended")? >> 32) as u32)
        })();
        let away = self.call(libc::SYS_munmap, [area, PAGE as u64, 0, 0, 0, 0]);
        done.and_then(|handle| away.map(|_| handle))
    }

    /// Have it make a descriptor of what has number `handle` in the card that it has as `card`,
    /// by the call `request`, and put that in the place of each of `all`: one open file for
    /// all of them.
    pub fn hand_out(
        &self,
        card: i32,
        request: u64,
        (handle, how): (u32, u32),
        all: &[(i32, i32)],
    ) -> Result<()> {
        let access = (libc::PROT_READ | libc::PROT_WRITE) as u64;
        let flags = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u64;
        let area = self.call(libc::SYS_mmap, [0, PAGE as u64, access, flags, !0, 0])?;
        let done = (|| {
            let words = [handle, how, !0, 0].map(u32::to_ne_bytes);
            write(self.pid, area, &words.concat())?;
            self.call(libc::SYS_ioctl, [card as u64, request, area, 0, 0, 0])
                .context("cannot make a descriptor of what is on the card")?;
            let word = read(self.pid, area + 8, 8);
            let new = u64::from(*word.first().context("the game has ended")? as u32);
            for (fd, flags) in all {
                let keep = (flags & libc::O_CLOEXEC) as u64;
                self.call(libc::SYS_dup3, [new, *fd as u64, keep, 0, 0, 0])
                    .context("cannot put a new descriptor in the place of the old one")?;
            }
            self.call(libc::SYS_close, [new, 0, 0, 0, 0, 0]).map(drop)
        })();
        let away = self.call(libc::SYS_munmap, [area, PAGE as u64, 0, 0, 0, 0]);
        done.and(away.map(drop))
    }

    /// Put empty address space at these places, each an address and a size. After an
    /// error some of them may have it.
    pub fn reserve(&self, places: &[(u64, u64)]) -> Result<()> {
        let flags = libc::MAP_FIXED | EMPTY;
        let call = |&(at, size): &(u64, u64)| map_call(at, size, 0, flags, -1, 0);
        self.make_all(&places.iter().map(call).collect::<Vec<_>>(), places)
    }

    /// Map pieces of graphics buffers. After an error some of them may be there.
    ///
    /// The kernel maps a buffer only from its start on (`drm_gem_mmap` looks for one that
    /// begins there), and gives a piece from further inside only to a program that takes
    /// a mapping apart. So we do that too: the buffer is mapped somewhere else,
    /// from its start to the end of the piece, and the piece is moved to its place. As the
    /// size stays the same, the kernel allows that (`VM_DONTEXPAND` and `VM_PFNMAP`), and it
    /// never joins two pieces to one.
    pub fn map_pieces(&self, pieces: &[Piece]) -> Result<()> {
        self.map_pieces_with(pieces, 0)
    }

    /// The same with at least `count` calls, of which some may do nothing.
    fn map_pieces_with(&self, pieces: &[Piece], count: usize) -> Result<()> {
        let calls = |room| {
            let mut calls = calls_for(pieces, room);
            calls.resize(calls.len().max(count), NOTHING);
            calls
        };
        let places: Vec<_> = pieces.iter().map(|it| (it.at, it.size)).collect();
        let inside = pieces.iter().filter(|it| it.offset > 0);
        let Some(size) = inside.map(|it| it.offset + it.size).max() else {
            return self.make_all(&calls(0), &places);
        };
        let room = self.room(size, &places)?;
        let done = self.make_all(&calls(room), &places);
        // What is left there would keep the last buffer.
        done.and(self.free(room, size))
    }

    /// Do that at other places, have `look` see what is there, and take it away again. It takes
    /// as much address space as to map `count` of them.
    pub fn try_pieces(
        &self,
        mut pieces: Vec<Piece>,
        count: usize,
        look: impl FnOnce(&[Piece]) -> Result<()>,
    ) -> Result<()> {
        let mut size = 0;
        for piece in &mut pieces {
            piece.at = size;
            // Never one after the other.
            size += piece.size + PAGE as u64;
        }
        let room = self.room(size, &[])?;
        pieces.iter_mut().for_each(|it| it.at += room);
        let map = || self.map_pieces_with(&pieces, count * CALLS);
        let done = map().and_then(|()| look(&pieces));
        done.and(self.free(room, size))
    }

    /// Address space that is free, and in none of `places`. The kernel leaves a hole where it
    /// has failed to put something in the place of something else, and would give that.
    fn room(&self, size: u64, places: &[(u64, u64)]) -> Result<u64> {
        let mut wrong = Vec::new();
        let found = loop {
            let at = match self.call(libc::SYS_mmap, [0, size, 0, EMPTY as u64, !0, 0]) {
                Ok(at) => at,
                Err(error) => break Err(error),
            };
            let is_there = |&(from, long): &(u64, u64)| from < at + size && at < from + long;
            if !places.iter().any(is_there) {
                break Ok(at);
            }
            wrong.push(at);
        };
        let away = wrong.into_iter().try_for_each(|at| self.free(at, size));
        found.and_then(|at| away.map(|()| at))
    }

    /// Twice if need be.
    fn free(&self, at: u64, size: u64) -> Result<()> {
        let free = || self.call(libc::SYS_munmap, [at, size, 0, 0, 0, 0]);
        free().or_else(|_| free()).map(drop)
    }

    /// Have the process give these pieces of its memory back to the system, each
    /// an address and a size.
    pub fn give_back(&self, pieces: &[(u64, u64)]) -> Result<()> {
        let call = |&(at, size): &(u64, u64)| -> Call {
            let (number, how) = (libc::SYS_madvise as u64, libc::MADV_DONTNEED as u64);
            [number, 0, at, size, how, 0, 0, 0]
        };
        self.make_all(&pieces.iter().map(call).collect::<Vec<_>>(), &[])
    }

    /// Have it make all these calls in one go, which change what is at `places`.
    fn make_all(&self, calls: &[Call], places: &[(u64, u64)]) -> Result<()> {
        // A page for the code, and then what it says and the list.
        let size = (PAGE + (24 + size_of_val(calls)).next_multiple_of(PAGE)) as u64;
        let area = self.room(size, places)?;
        let done = self.make_from(area, size, calls);
        done.and(self.free(area, size))
    }

    fn make_from(&self, area: u64, size: u64, calls: &[Call]) -> Result<()> {
        let access = (libc::PROT_READ | libc::PROT_WRITE) as u64;
        self.call(libc::SYS_mprotect, [area, size, access, 0, 0, 0])?;
        // In a test one of them is to fail in there: at no whole page.
        let checked = |call: &Call| {
            let mut call = *call;
            call[2] += u64::from(faults::pass().is_err());
            call
        };
        let list: Vec<u8> = (calls.iter().flat_map(checked))
            .flat_map(u64::to_ne_bytes)
            .collect();
        let says = area + PAGE as u64;
        let first = says + 24;
        let end = first + list.len() as u64;
        write(self.pid, area, make_all_code())?;
        write(self.pid, first, &list)?;
        let access = (libc::PROT_READ | libc::PROT_EXEC) as u64;
        self.call(libc::SYS_mprotect, [area, PAGE as u64, access, 0, 0, 0])?;

        let mut regs = self.regs;
        (regs.rip, regs.rbx, regs.r12, regs.r13) = (area, first, end, says);
        set_registers(self.tid, &regs)?;
        ptrace(libc::PTRACE_CONT, self.tid, 0, 0).context("the game has ended")?;
        let said = self.wait_until_said(says);
        let _ = ptrace(libc::PTRACE_INTERRUPT, self.tid, 0, 0);
        ensure!(stand_still(self.tid)?, "the game has ended");
        let (came_to, gave) = said?;
        if came_to == end {
            return Ok(());
        }
        let gave = gave as i64;
        ensure!(
            (-4095..0).contains(&gave),
            "the game's memory went elsewhere"
        );
        Err(anyhow!(Error::from_raw_os_error(-gave as i32)))
    }

    /// Wait until the loop is over: how far it came, and what the last call gave.
    fn wait_until_said(&self, says: u64) -> Result<(u64, u64)> {
        let end = Instant::now() + MAPS_WITHIN;
        loop {
            if let Some(status) = look(self.tid)? {
                ensure!(libc::WIFSTOPPED(status), "the game has ended");
                // Only that the game was told to go on, just before.
                ensure!(status >> 16 == EVENT_STOP, "a signal came in between");
                ptrace(libc::PTRACE_CONT, self.tid, 0, 0).context("the game has ended")?;
            }
            match read(self.pid, says, 24)[..] {
                [0, _, _] => {}
                [_, came_to, gave] => return Ok((came_to, gave)),
                _ => bail!("the game has ended"),
            }
            ensure!(Instant::now() < end, "the game does not get on");
            std::thread::sleep(Duration::from_micros(100));
        }
    }
}

pub fn write(pid: i32, to: u64, bytes: &[u8]) -> Result<()> {
    faults::pass()?;
    let from = libc::iovec {
        iov_base: bytes.as_ptr() as *mut _,
        iov_len: bytes.len(),
    };
    let there = libc::iovec {
        iov_base: to as *mut _,
        iov_len: bytes.len(),
    };
    // Safety: it only reads from `bytes`; the other address is not ours.
    let done = unsafe { libc::process_vm_writev(pid, &from, 1, &there, 1, 0) };
    if done != bytes.len() as isize {
        return Err(Error::last_os_error()).context("cannot write to the game");
    }
    Ok(())
}

/// The words of `size` bytes at `from` in a process, as far as they are there.
pub fn read(pid: i32, from: u64, size: usize) -> Vec<u64> {
    let mut words = vec![0u64; size / 8];
    let mut got = 0;
    while got < size {
        // To the end of a page: the call gives nothing of a piece that is not
        // all there.
        let at = from as usize + got;
        let piece = (4096 - at % 4096).min(size - got);
        let to = libc::iovec {
            iov_base: words.as_mut_ptr().wrapping_byte_add(got).cast(),
            iov_len: piece,
        };
        let of = libc::iovec {
            iov_base: at as *mut _,
            iov_len: piece,
        };
        // Safety: `to` is within `words`; the other address is not ours.
        if unsafe { libc::process_vm_readv(pid, &to, 1, &of, 1, 0) } != piece as isize {
            break;
        }
        got += piece;
    }
    words.truncate(got / 8);
    words
}

/// The same in bytes, from any address.
pub fn read_bytes(pid: i32, from: u64, size: usize) -> Vec<u8> {
    let before = (from % 8) as usize;
    let words = read(
        pid,
        from - before as u64,
        (before + size).next_multiple_of(8),
    );
    let bytes = words.iter().flat_map(|it| it.to_ne_bytes());
    bytes.skip(before).take(size).collect()
}

/// Whether thread `tid`, which stands still, may just have asked where a buffer is to be
/// mapped, and got one of `answers`. Seen without tracing it: the answer is on its
/// stack then. It can also be there from before.
pub fn may_be_mapping(pid: i32, tid: i32, answers: &HashSet<u64>) -> Result<bool> {
    let path = format!("/proc/{pid}/task/{tid}/syscall");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(false); // It has ended.
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let hex = |at: usize| {
        let word = words.get(at)?.trim_start_matches("0x");
        u64::from_str_radix(word, 16).ok()
    };
    let stack = match words.first().map(|it| it.parse::<i64>()) {
        // Not in a call: the stack, and where it is.
        Some(Ok(-1)) => hex(1),
        // Its number, six arguments, and the same.
        Some(Ok(libc::SYS_mmap)) => hex(7),
        Some(Ok(libc::SYS_ioctl)) if hex(2) == Some(crate::card::GEM_MMAP) => hex(7),
        Some(Ok(_)) => return Ok(false),
        _ => bail!("the game does not stand still"),
    };
    let stack = stack.context("the kernel does not say where a thread is")?;
    let words = read(pid, stack.saturating_sub(RED_ZONE) & !7, STACK);
    Ok(words.iter().any(|it| answers.contains(it)))
}

/// The kernel's own piece of code in every program, in what `maps` says: where it
/// is, and how long. A program can give a file a name that looks like it.
fn vdso(maps: &str) -> Option<(u64, usize)> {
    let line = maps.lines().find_map(|line| {
        let words: Vec<_> = line.split_whitespace().collect();
        matches!(words[..], [_, _, _, _, "0", "[vdso]"]).then(|| words[0])
    });
    let (from, to) = line?.split_once('-')?;
    let from = u64::from_str_radix(from, 16).ok()?;
    let size = u64::from_str_radix(to, 16).ok()?.checked_sub(from)?;
    // It has some pages.
    (size <= 64 << 10).then_some((from, size as usize))
}

/// The address of a system call instruction in a process: the vdso has one.
fn system_call_at(pid: i32) -> Result<u64> {
    let maps = std::fs::read_to_string(Path::new("/proc").join(format!("{pid}/maps")))?;
    let (from, size) = vdso(&maps).context("the game has no vdso")?;
    let code = read(pid, from, size);
    let code: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    let at = code.windows(2).position(|two| two == [0x0f, 0x05]);
    Ok(from + at.context("the vdso has no system call")? as u64)
}

/// Take note of what has ended among the threads that this one holds: until
/// then their own parent does not hear of it.
pub fn reap() {
    let mut status = 0;
    // Safety: it only writes to `status`.
    while unsafe {
        let options = libc::__WALL | libc::__WNOTHREAD | libc::WNOHANG;
        libc::waitpid(-1, &mut status, options) > 0
    } {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::process::{Child, Command};

    fn sleeper(seconds: &str) -> (Child, i32) {
        let child = Command::new("sleep").arg(seconds).spawn().unwrap();
        let pid = child.id() as i32;
        // Until it is in its long call, and no longer a copy of this process.
        std::thread::sleep(Duration::from_millis(100));
        (child, pid)
    }

    fn state(pid: i32) -> char {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        stat.rsplit_once(") ").unwrap().1.chars().next().unwrap()
    }

    #[test]
    fn a_program_that_made_calls_for_us_does_not_notice() {
        let began = Instant::now();
        let (mut child, pid) = sleeper("1");
        for _ in 0..20 {
            let traced = Traced::stop(pid).unwrap();
            assert_eq!(state(pid), 't');
            let got = traced.borrow(|thread| {
                assert!(thread.call(libc::SYS_close, [999, 0, 0, 0, 0, 0]).is_err());
                thread.call(libc::SYS_getpid, [0; 6])
            });
            assert_eq!(got.unwrap(), pid as u64);
            traced.release();
        }
        assert!(child.wait().unwrap().success());
        assert!(began.elapsed() >= Duration::from_secs(1));
    }

    #[test]
    fn a_thread_that_we_lost_sight_of_gets_its_own_work_back() {
        let began = Instant::now();
        let (mut child, pid) = sleeper("1");
        let traced = Traced::stop(pid).unwrap();
        for request in [libc::PTRACE_SYSCALL, libc::PTRACE_CONT] {
            let lost: Result<()> = traced.borrow(|thread| {
                // It waits in there for longer than we do.
                let mut regs = thread.regs;
                let time = [0u64, 300_000_000];
                write(pid, regs.rsp - 4096, &time.map(u64::to_ne_bytes).concat())?;
                // Not `nanosleep`: the kernel remembers only one of those to go on with, and the
                // program is in one itself.
                (regs.rax, regs.rdi, regs.rsi) = (libc::SYS_ppoll as u64, 0, 0);
                (regs.rdx, regs.r10) = (regs.rsp - 4096, 0);
                set_registers(thread.tid, &regs)?;
                ptrace(request, thread.tid, 0, 0)?;
                bail!("too late")
            });
            assert_eq!(lost.unwrap_err().to_string(), "too late");
            assert_eq!(state(pid), 't');
        }
        assert!(traced.is_whole());
        let got = traced.borrow(|thread| thread.call(libc::SYS_getpid, [0; 6]));
        assert_eq!(got.unwrap(), pid as u64);
        traced.release();
        assert!(child.wait().unwrap().success());
        assert!(began.elapsed() >= Duration::from_secs(1));
    }

    #[test]
    fn a_thread_that_nobody_holds_is_seen() {
        let code = "import threading, time\n\
                    time.sleep(.5)\n\
                    threading.Thread(target=time.sleep, args=(2,)).start()";
        let mut child = Command::new("python3").args(["-c", code]).spawn().unwrap();
        let pid = child.id() as i32;
        let mut traced = Traced::stop(pid).unwrap();
        assert!(traced.is_whole());
        let tids = std::mem::take(&mut traced.tids);
        assert!(!traced.is_whole());
        traced.tids = tids;
        traced.release();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn only_the_kernels_own_code_is_taken_for_it() {
        let own = "7ffd1000-7ffd3000 r-xp 00000000 00:00 0      [vdso]\n";
        assert_eq!(vdso(own), Some((0x7ffd_1000, 0x2000)));
        let file = "1000-9000000 r--p 00000000 00:1f 77      /tmp/x[vdso]\n";
        let spaced = "1000-9000000 r--p 00000000 00:1f 0      /tmp/x [vdso]\n";
        for other in [file, spaced] {
            assert_eq!(vdso(other), None);
            assert_eq!(vdso(&format!("{other}{own}")), vdso(own));
        }
        assert_eq!(vdso("1000-9000000 r-xp 0 00:00 0 [vdso]"), None);
    }

    #[test]
    fn the_thread_that_waits_makes_the_calls() {
        // The first one is hardly ever in a system call.
        let code = "import threading, time\n\
                    threading.Thread(target=time.sleep, args=(4,), daemon=True).start()\n\
                    end = time.monotonic() + 3\n\
                    while time.monotonic() < end: pass";
        let mut child = Command::new("python3").args(["-c", code]).spawn().unwrap();
        // It takes a while to start on a busy computer.
        let threads = format!("/proc/{}/task", child.id());
        let end = Instant::now() + Duration::from_secs(20);
        while std::fs::read_dir(&threads).unwrap().count() < 2 {
            assert!(Instant::now() < end, "it has no second thread");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(100));
        for _ in 0..20 {
            let traced = Traced::stop(child.id() as i32).unwrap();
            assert_eq!(traced.tids.len(), 2);
            assert!(traced.lendable().unwrap().1.orig_rax as i64 >= 0);
            traced
                .borrow(|it| it.call(libc::SYS_getpid, [0; 6]))
                .unwrap();
            traced.release();
            // Until the one that waits is in its call again.
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(child.wait().unwrap().success());
        // Where none waits, the first one has to.
        let mut child = Command::new("sh")
            .args(["-c", "while :; do :; done"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let traced = Traced::stop(child.id() as i32).unwrap();
        let pid = traced.borrow(|it| it.call(libc::SYS_getpid, [0; 6]));
        assert_eq!(pid.unwrap(), u64::from(child.id()));
        traced.release();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn many_mappings_are_made_in_one_go() {
        let (mut child, pid) = sleeper("1");
        let traced = Traced::stop(pid).unwrap();
        let mapped = || {
            let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap();
            maps.lines().filter(|it| it.contains(" r--p ")).count()
        };
        let before = mapped();
        // Every other page, or the kernel would make one piece of them.
        const MANY: u64 = 5000;
        let room = traced.borrow(|thread| thread.room(MANY * 8192, &[]));
        let room = room.unwrap();
        let flags = libc::MAP_FIXED | libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let at = |number: u64| map_call(room + number * 8192, 4096, libc::PROT_READ, flags, -1, 0);
        let make = |calls: &[Call]| traced.borrow(|thread| thread.make_all(calls, &[]));
        let all: Vec<_> = (0..MANY).map(at).collect();
        // Going on in the middle of it does no harm.
        crate::process::send(pid, libc::SIGCONT);
        make(&all).unwrap();
        assert_eq!(mapped(), before + MANY as usize);
        // What cannot be done is said, and nothing after it is done.
        let mut wrong = vec![at(0), at(1), at(2)];
        wrong[1][6] = 999;
        wrong[1][5] = (libc::MAP_FIXED | libc::MAP_SHARED) as u64;
        let error = make(&wrong).unwrap_err();
        assert!(error.to_string().contains("descriptor"), "{error}");
        make(&[]).unwrap();
        traced.release();
        assert!(child.wait().unwrap().success());
    }

    /// A buffer of `size` bytes: the device, and where on it that is. An ordinary file, which takes
    /// any offset, or with `FERESTRE_TEST_DRM=/dev/dri/...` one of a real driver: see
    /// `tests/drm_pieces.c`.
    fn buffer(size: u64) -> (OwnedFd, u64) {
        let new = |fd| unsafe { OwnedFd::from_raw_fd(fd) };
        let Some(node) = std::env::var_os("FERESTRE_TEST_DRM") else {
            let file = new(unsafe { libc::memfd_create(c"buffer".as_ptr(), 0) });
            assert_eq!(
                unsafe { libc::ftruncate(file.as_raw_fd(), 8192 + size as i64) },
                0
            );
            return (file, 8192);
        };
        let node = std::ffi::CString::new(node.into_encoded_bytes()).unwrap();
        // For the program to have it too, it is not closed for others.
        let card = new(unsafe { libc::open(node.as_ptr(), libc::O_RDWR) });
        let ask = |request: u64, it: &mut [u64; 4]| unsafe {
            libc::ioctl(card.as_raw_fd(), request as _, it.as_mut_ptr()) == 0
        };
        // Intel's, which has no other kind without more rights.
        let mut made = [size, 0, 0, 0];
        if ask(0xc010_645b, &mut made) {
            let mut place = [made[1] & 0xffff_ffff, 0, 2, 0];
            assert!(ask(0xc020_6464, &mut place));
            return (card, place[1]);
        }
        // A plain picture of 1024 by `size / 4096`, which every driver has.
        let mut made = [(size / 4096) | (1024 << 32), 32, 0, 0];
        assert!(ask(0xc020_64b2, &mut made), "no buffer there");
        assert_eq!(made[3], size);
        let mut place = [made[2] & 0xffff_ffff, 0, 0, 0];
        assert!(ask(0xc010_64b3, &mut place));
        (card, place[1])
    }

    #[test]
    fn pieces_of_a_buffer_are_where_and_what_they_were() {
        const MANY: u64 = 256;
        let size = MANY * 4096;
        let (card, buffer) = buffer(size);
        let own = |flags, fd, offset: u64| unsafe {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let at = libc::mmap(
                std::ptr::null_mut(),
                size as usize,
                access,
                flags,
                fd,
                offset as i64,
            );
            assert_ne!(at, libc::MAP_FAILED);
            std::slice::from_raw_parts_mut(at.cast::<u64>(), size as usize / 8)
        };
        let content = own(libc::MAP_SHARED, card.as_raw_fd(), buffer);
        (0..).zip(&mut *content).for_each(|(at, word)| *word = at);
        // What the program sees, it writes in here: of a card's memory the kernel gives nobody else any.
        let seen = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"seen".as_ptr(), 0)) };

        let (mut child, pid) = sleeper("20");
        let traced = Traced::stop(pid).unwrap();
        // In an order of its own, some twice, and every other one only to be read.
        let access = |at: u64| match at % 2 {
            0 => libc::PROT_READ | libc::PROT_WRITE,
            _ => libc::PROT_READ,
        };
        let mut all: Vec<_> = (0..MANY)
            .map(|at| Piece {
                at: at * 4096,
                size: 4096,
                access: access(at),
                fd: card.as_raw_fd(),
                buffer,
                offset: at * 37 % (MANY - 1) * 4096,
            })
            .collect();
        let shared = || {
            let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap();
            let wanted = |it: &&str| it.contains(" rw-s ") || it.contains(" r--s ");
            maps.lines()
                .filter(wanted)
                .map(String::from)
                .collect::<Vec<_>>()
        };
        // The C library can have a file of its own mapped like that.
        let before = shared();
        let lines = || {
            let mut all = shared();
            all.retain(|it| !before.contains(it));
            all
        };
        let is_there = |all: &[Piece]| {
            let lines = lines();
            ensure!(lines.len() == all.len(), "{} pieces", lines.len());
            for it in all {
                let from = format!("{:x}-{:x} ", it.at, it.at + it.size);
                let rights = if it.access == libc::PROT_READ {
                    "r--s"
                } else {
                    "rw-s"
                };
                let line = format!("{from}{rights} {:08x} ", it.buffer + it.offset);
                ensure!(lines.iter().any(|it| it.starts_with(&line)), "no {line}");
            }
            Ok(())
        };
        // First somewhere, and nothing of that is left.
        traced
            .borrow(|it| it.try_pieces(all.clone(), 1000, is_there))
            .unwrap();
        assert!(lines().is_empty());

        let room = traced.borrow(|it| it.room(size, &[])).unwrap();
        all.iter_mut().for_each(|it| it.at += room);
        let places: Vec<_> = all.iter().map(|it| (it.at, it.size)).collect();
        for _ in 0..3 {
            traced.borrow(|it| it.map_pieces(&all)).unwrap();
            is_there(&all).unwrap();
            let words: Vec<u8> = traced
                .borrow(|it| {
                    let write = [seen.as_raw_fd() as u64, room, size, 0, 0, 0];
                    assert_eq!(it.call(libc::SYS_pwrite64, write)?, size);
                    let out = own(libc::MAP_SHARED, seen.as_raw_fd(), 0);
                    Ok(out.iter().flat_map(|it| it.to_ne_bytes()).collect())
                })
                .unwrap();
            for (piece, words) in all.iter().zip(words.chunks(4096)) {
                let first = u64::from_ne_bytes(words[..8].try_into().unwrap());
                assert_eq!(first, piece.offset / 8);
            }
            // One that cannot be mapped leaves a hole, and nothing of ours is put there.
            let mut wrong = all.clone();
            let is_real = std::env::var_os("FERESTRE_TEST_DRM").is_some();
            wrong[100].buffer += if is_real { 1 << 50 } else { 1 };
            traced.borrow(|it| it.map_pieces(&wrong)).unwrap_err();
            traced.borrow(|it| it.reserve(&places)).unwrap();
            assert!(lines().is_empty());
        }
        // As many as a big game has take a moment.
        let many: Vec<_> = all.iter().cycle().take(74_000).cloned().collect();
        let began = Instant::now();
        traced.borrow(|it| it.map_pieces(&many)).unwrap();
        println!("74,000 pieces in {:?}", began.elapsed());
        assert!(began.elapsed() < Duration::from_secs(10));
        is_there(&all).unwrap();
        traced.borrow(|it| it.map_pieces(&[])).unwrap();
        traced.release();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn what_one_piece_leaves_behind_goes_with_the_next() {
        let piece = |offset: u64| Piece {
            at: 1 << 40,
            size: 4096,
            access: 0,
            fd: 3,
            buffer: 0,
            offset: offset * 4096,
        };
        // Every other one, the last first.
        let all: Vec<_> = (0..50).rev().map(|it| piece(it * 2)).collect();
        let calls = calls_for(&all, 1 << 30);
        let maps = calls
            .iter()
            .filter(|it| it[0] == libc::SYS_mmap as u64 && it[2] == 1 << 30);
        let sizes: Vec<_> = maps.map(|it| it[3]).collect();
        assert_eq!(sizes.len(), 49);
        assert!(sizes.is_sorted());
    }

    #[test]
    fn a_hole_is_left_alone() {
        let (mut child, pid) = sleeper("20");
        let traced = Traced::stop(pid).unwrap();
        traced
            .borrow(|it| {
                // As the kernel gives what was free last, and so just the hole.
                let hole = it.room(8 << 20, &[])?;
                it.free(hole, 8 << 20)?;
                assert_eq!(it.room(8 << 20, &[])?, hole);
                it.free(hole, 8 << 20)?;
                let other = it.room(4096, &[(hole, 8 << 20)])?;
                assert!(!(hole..hole + (8 << 20)).contains(&other));
                it.free(other, 4096)
            })
            .unwrap();
        traced.release();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_program_that_has_ended_does_not_stand_in_the_way() {
        let (mut child, pid) = sleeper("0");
        assert_eq!(state(pid), 'Z');
        assert!(Traced::stop(pid).unwrap().tids.is_empty());
        child.wait().unwrap();
        // One that is there, and that nobody may trace: the first program.
        assert!(Traced::stop(1).is_err());
    }

    #[test]
    fn a_stopped_program_goes_on_when_its_tracer_is_gone() {
        let (mut child, pid) = sleeper("0.5");
        std::thread::spawn(move || drop(Traced::stop(pid).unwrap()))
            .join()
            .unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn one_that_must_not_go_on_stands_still_without_its_tracer() {
        let (mut child, pid) = sleeper("0.5");
        std::thread::spawn(move || {
            let _traced = Traced::stop(pid).unwrap();
            crate::process::send(pid, libc::SIGSTOP);
        })
        .join()
        .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(state(pid), 'T');
        // Whoever takes it over calls that off, and can still use it.
        let traced = Traced::stop(pid).unwrap();
        crate::process::send(pid, libc::SIGCONT);
        let got = traced.borrow(|thread| thread.call(libc::SYS_getpid, [0; 6]));
        assert_eq!(got.unwrap(), pid as u64);
        traced.release();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn one_that_was_ended_is_gone_at_once() {
        let code = "import threading, time\n\
                    for _ in range(20): threading.Thread(target=time.sleep, args=(9,)).start()";
        let mut child = Command::new("python3").args(["-c", code]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let pid = child.id() as i32;
        let traced = Traced::stop(pid).unwrap();
        assert!(traced.tids.len() > 1);
        traced.kill();
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        let _ = child.wait();
    }

    #[test]
    fn a_program_ends_with_us_only_while_it_should() {
        for (on, survives) in [(true, false), (false, true)] {
            let (mut child, pid) = sleeper("0.5");
            std::thread::spawn(move || {
                let traced = Traced::stop(pid).unwrap();
                traced.end_with_us(true).unwrap();
                traced.end_with_us(on).unwrap();
            })
            .join()
            .unwrap();
            assert_eq!(child.wait().unwrap().success(), survives);
        }
    }
}
