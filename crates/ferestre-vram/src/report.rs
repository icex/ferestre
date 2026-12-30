//! For the log of a launch, where a game's graphics memory stays on the card: all reasons
//! that are found, not just the first, and how much of which kind the game has where. So one
//! try tells enough to do something about it. Only numbers: nothing of what is in a buffer.

use crate::card::{Card, GpuMap, DCC, VRAM};
use crate::process::{self, Open};
use crate::{copy, linux, Client, Program, Survey, PROC, SPARE};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

/// The most kinds of buffers, and areas of addresses, of one device.
const LINES: usize = 24;

/// How many, and how many bytes.
#[derive(Clone, Copy, Default)]
pub struct Sum(usize, u64);

impl Sum {
    pub fn add(&mut self, bytes: u64) {
        self.0 += 1;
        self.1 += bytes;
    }
}

impl std::fmt::Display for Sum {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "{} with {} KB", self.0, self.1 >> 10)
    }
}

fn say(reasons: &[String], rest: &str) {
    let mut text = String::from("-- the graphics memory stays on the card, because:\n");
    for reason in reasons {
        let _ = writeln!(text, "--   {reason}");
    }
    text += rest;
    // A log that cannot be written is no reason to fail.
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// What speaks against moving the graphics memory of a game that still runs.
pub fn before(cgroup: &Path, program: Program, first: &anyhow::Error) {
    // Then there is nothing that could be moved.
    if process::has_nothing(first) {
        return;
    }
    let proc = Path::new(PROC);
    let game = process::game(cgroup);
    let mut reasons = vec![format!("{first:#}")];
    let mut whole = Open::default();
    for pid in &game {
        match process::open(proc, &[*pid]) {
            Ok(open) => {
                if program == Program::Linux {
                    let stays = linux::graphics_stay(&open).err();
                    reasons.extend(stays.map(|why| format!("{why:#}")));
                }
                whole.clients.extend(open.clients);
            }
            // Most processes of a game have nothing on a card.
            Err(why) if process::has_nothing(&why) => {}
            Err(why) => reasons.push(format!("{why:#}")),
        }
    }
    if process::is_open_elsewhere(proc, &game, &whole) {
        reasons.push("another program uses the game's graphics".into());
    }
    let free = process::available();
    if free < copy::MEMORY + SPARE {
        reasons.push(format!("only {} MB of memory are free", free >> 20));
    }
    let mut seen = BTreeSet::new();
    reasons.retain(|it| seen.insert(it.clone()));
    say(&reasons, "");
}

/// The same for one that stands still, with all that it has on the card.
pub fn after(found: &Survey, reasons: &[String]) {
    let mut text = String::new();
    let devices = found.clients.iter().zip(&found.cards).zip(&found.stays);
    for (number, ((client, card), stays)) in devices.enumerate() {
        let _ = writeln!(text, "--   device {} of {}:", number + 1, found.cards.len());
        device(&mut text, client, card, stays);
    }
    let pieces = found.cpu_maps.len();
    let _ = writeln!(text, "--   {pieces} pieces are mapped by its processes");
    say(reasons, &text);
}

fn device(text: &mut String, client: &Client, card: &Card, stays: &BTreeMap<&'static str, Sum>) {
    let mut kinds: BTreeMap<_, Sum> = BTreeMap::new();
    let (mut all, mut packed, mut most) = (Sum::default(), 0, 0);
    let mut maps: Vec<GpuMap> = Vec::new();
    for buffer in &client.buffers {
        all.add(buffer.size);
        packed += usize::from(buffer.flags & DCC != 0);
        most = most.max(buffer.maps.len());
        let kind = (buffer.domains, buffer.flags, buffer.align);
        kinds.entry(kind).or_default().add(buffer.size);
        maps.extend(&buffer.maps);
    }
    let biggest = client.buffers.iter().map(|it| it.size).max().unwrap_or(0);
    let normal = client.buffers.iter().filter(|it| it.domains & VRAM == 0);
    let normal: u64 = normal.map(|it| it.size).sum();
    let _ = writeln!(
        text,
        "--     buffers that could go: {all}, of which {} KB are normal memory; the biggest has \
         {} KB; {packed} hold packed pictures",
        normal >> 10,
        biggest >> 10
    );
    for (what, sum) in stays {
        let _ = writeln!(text, "--     buffers that stay, {what}: {sum}");
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|(_, sum)| std::cmp::Reverse(sum.1));
    for ((domains, flags, align), sum) in kinds.iter().take(LINES) {
        let _ = writeln!(
            text,
            "--     domains {domains:#x}, flags {flags:#x}, aligned to {align:#x}: {sum}"
        );
    }
    if kinds.len() > LINES {
        let _ = writeln!(text, "--     and {} more kinds", kinds.len() - LINES);
    }

    let own = maps.len();
    for handle in client.stay.iter().flatten() {
        maps.extend(card.gpu_maps(*handle).unwrap_or_default());
    }
    let _ =
        writeln!(
        text,
        "--     GPU addresses: {} places, {own} of them of buffers that could go, at most {most} \
         of one buffer. The kernel does not tell of areas without one. The card allows {}",
        maps.len(),
        card.addresses().map_or("?".into(), |all| {
            let all = all.iter().map(|it| format!("{:#x}-{:#x}", it.start, it.end));
            all.collect::<Vec<_>>().join(" and ")
        })
    );
    for (from, to, sum) in areas(maps) {
        let _ = writeln!(text, "--     {from:#x}-{to:#x}: {sum}");
    }
}

/// The areas in which these are, with what is near each other in one.
fn areas(mut maps: Vec<GpuMap>) -> Vec<(u64, u64, Sum)> {
    maps.sort_by_key(|it| it.addr);
    let mut near = 1 << 30;
    loop {
        let mut all: Vec<(u64, u64, Sum)> = Vec::new();
        for map in &maps {
            let end = map.addr.saturating_add(map.size);
            match all.last_mut() {
                Some(last) if map.addr.saturating_sub(last.1) < near => last.1 = last.1.max(end),
                _ => all.push((map.addr, end, Sum::default())),
            }
            all.last_mut().expect("it was just made").2.add(map.size);
        }
        if all.len() <= LINES {
            return all;
        }
        near *= 8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_places_are_told_in_few_lines() {
        let map = |addr| GpuMap {
            addr,
            size: 4096,
            ..GpuMap::default()
        };
        let near = areas(vec![map(1 << 40), map(1 << 32), map((1 << 32) + 8192)]);
        let ends: Vec<_> = near.iter().map(|it| (it.0, it.1, it.2 .0)).collect();
        let first = (1 << 32, (1 << 32) + 12288, 2);
        assert_eq!(ends, [first, (1 << 40, (1 << 40) + 4096, 1)]);
        let far = areas((0..5000).map(|at| map(at << 33)).collect());
        assert!(far.len() <= LINES);
        assert_eq!(far.iter().map(|it| it.2 .0).sum::<usize>(), 5000);
        assert!(areas(Vec::new()).is_empty());
    }
}
