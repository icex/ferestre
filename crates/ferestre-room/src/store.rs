//! The one file that holds a game: many streams, each a name and its bytes,
//! encrypted. It holds pictures and words of what somebody did, so nothing of it
//! is on the disk as it is.
//!
//! ```text
//! head      where the index is, the seal of that, and a random number
//! pieces    of the streams, in the order in which they came
//! index     for each stream its pieces: place, length and seal
//! ```
//!
//! The key of a file is made of the save's and of the random number in its head, as a
//! save can take more than one try. So each piece is written once with its key, and its
//! place is a nonce that never comes again. The index has all the seals and is sealed
//! itself: a file that is not whole, or not all of the same one, does not open.

use anyhow::{anyhow, ensure, Context, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, Tag, UnboundKey, AES_256_GCM};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub type Key = [u8; 32];
type Seal = [u8; 16];

/// How much is encrypted at a time.
pub const PIECE: usize = 1 << 20;
/// What a file that is written around the page cache is written in.
const BLOCK: usize = 4096;
const WORKERS: usize = 4;
/// Pieces that wait to be written.
const WAIT: usize = 4;
const MAGIC: &[u8; 16] = b"ferestre game 2\n";
pub const DAMAGED: &str = "what was kept of the game is damaged";

#[repr(align(4096))]
#[derive(Clone, Copy)]
#[allow(dead_code)] // Only its size and its place count.
struct Block([u8; BLOCK]);

/// Memory that such a file takes.
pub struct Buffer {
    blocks: Vec<Block>,
    pub len: usize,
}

impl Buffer {
    pub fn new(size: usize) -> Buffer {
        Buffer {
            blocks: vec![Block([0; BLOCK]); size.div_ceil(BLOCK)],
            len: 0,
        }
    }

    pub fn all(&mut self) -> &mut [u8] {
        // Safety: a block is an array of bytes and nothing else.
        unsafe {
            std::slice::from_raw_parts_mut(
                self.blocks.as_mut_ptr().cast(),
                self.blocks.len() * BLOCK,
            )
        }
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        let len = self.len;
        &mut self.all()[..len]
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Piece {
    at: u64,
    len: u32,
    seal: Seal,
}

type Index = BTreeMap<String, Vec<Piece>>;

/// For the file with this random number.
fn cipher(key: &Key, salt: &Key) -> Result<LessSafeKey> {
    let own = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), salt);
    let key = UnboundKey::new(&AES_256_GCM, own.as_ref()).map_err(|_| anyhow!("that is no key"))?;
    Ok(LessSafeKey::new(key))
}

fn nonce(at: u64) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(&at.to_le_bytes());
    Nonce::assume_unique_for_key(bytes)
}

fn seal(cipher: &LessSafeKey, at: u64, content: &mut [u8]) -> Result<Seal> {
    let seal = cipher
        .seal_in_place_separate_tag(nonce(at), Aad::from(MAGIC), content)
        .map_err(|_| anyhow!("cannot encrypt"))?;
    Ok(seal.as_ref().try_into().expect("a seal has 16 bytes"))
}

fn open(cipher: &LessSafeKey, at: u64, seal: Seal, content: &mut [u8]) -> Result<()> {
    let aad = Aad::from(MAGIC);
    cipher
        .open_in_place_separate_tag(nonce(at), aad, Tag::from(seal), content, 0..)
        .map_err(|_| anyhow!(DAMAGED))?;
    Ok(())
}

/// Around the page cache where the file system can: it would fill the memory that
/// is to be freed.
fn open_file(path: &Path, options: &mut std::fs::OpenOptions) -> std::io::Result<File> {
    let direct = options.clone().custom_flags(libc::O_DIRECT).open(path);
    direct.or_else(|_| options.custom_flags(0).open(path))
}

struct Shared {
    file: File,
    cipher: LessSafeKey,
    next: AtomicU64,
    /// Each piece by its place in the file.
    seals: Mutex<BTreeMap<u64, Seal>>,
    error: Mutex<Option<anyhow::Error>>,
}

struct Job {
    at: u64,
    content: Buffer,
}

/// A file that is being written.
pub struct Writer {
    shared: Arc<Shared>,
    jobs: SyncSender<Job>,
    workers: Vec<JoinHandle<()>>,
    salt: Key,
    streams: BTreeMap<String, Vec<(u64, u32)>>,
}

impl Writer {
    pub fn new(path: &Path, key: &Key) -> Result<Writer> {
        let file = open_file(
            path,
            File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600),
        )
        .with_context(|| format!("cannot make {}", path.display()))?;
        let salt = crate::key::new()?;
        let shared = Arc::new(Shared {
            file,
            cipher: cipher(key, &salt)?,
            next: AtomicU64::new(BLOCK as u64),
            seals: Mutex::default(),
            error: Mutex::default(),
        });
        let (jobs, take) = sync_channel(WAIT);
        let take = Arc::new(Mutex::new(take));
        let workers = (0..WORKERS)
            .map(|_| {
                let (shared, take) = (Arc::clone(&shared), Arc::clone(&take));
                std::thread::spawn(move || work(&shared, &take))
            })
            .collect();
        Ok(Writer {
            shared,
            jobs,
            workers,
            salt,
            streams: BTreeMap::new(),
        })
    }

    /// Whether nothing has gone wrong yet.
    pub fn is_well(&self) -> bool {
        let error = self.shared.error.lock().expect("nobody panics with it");
        error.is_none()
    }

    /// Add to the end of a stream, which begins with this if it is new.
    pub fn add(&mut self, stream: &str, content: Buffer) -> Result<()> {
        let len = content.len;
        let room = len.next_multiple_of(BLOCK) as u64;
        let pieces = self.streams.entry(stream.into()).or_default();
        if len == 0 {
            return Ok(());
        }
        let at = self.shared.next.fetch_add(room, Ordering::Relaxed);
        pieces.push((at, u32::try_from(len)?));
        let sent = self.jobs.send(Job { at, content });
        sent.map_err(|_| anyhow!("nothing is written any more"))
    }

    pub fn add_bytes(&mut self, stream: &str, bytes: &[u8]) -> Result<()> {
        self.add(stream, Buffer::new(0))?;
        for part in bytes.chunks(PIECE) {
            let mut content = Buffer::new(part.len());
            content.len = part.len();
            content.bytes().copy_from_slice(part);
            self.add(stream, content)?;
        }
        Ok(())
    }

    /// Write the rest, and have all of it on the disk. Returns the file's size.
    pub fn finish(self) -> Result<u64> {
        drop(self.jobs);
        for worker in self.workers {
            worker.join().map_err(|_| anyhow!("writing stopped"))?;
        }
        let shared = &self.shared;
        if let Some(error) = shared.error.lock().expect("nobody panics with it").take() {
            return Err(error);
        }
        let seals = shared.seals.lock().expect("nobody panics with it");
        let index: Index = self
            .streams
            .into_iter()
            .map(|(name, pieces)| {
                let with_seal = |(at, len)| Piece {
                    at,
                    len,
                    seal: seals[&at],
                };
                (name, pieces.into_iter().map(with_seal).collect())
            })
            .collect();
        let index = serde_json::to_vec(&index)?;
        let at = shared.next.load(Ordering::Relaxed);
        let mut content = Buffer::new(index.len());
        content.len = index.len();
        content.bytes().copy_from_slice(&index);
        let sealed = seal(&shared.cipher, at, content.bytes())?;
        shared.file.write_all_at(content.all(), at)?;
        shared.file.sync_data()?;

        let mut head = Buffer::new(BLOCK);
        let parts: [&[u8]; 5] = [
            MAGIC,
            &at.to_le_bytes(),
            &(index.len() as u64).to_le_bytes(),
            &sealed,
            &self.salt,
        ];
        head.all()[..80].copy_from_slice(&parts.concat());
        shared.file.write_all_at(head.all(), 0)?;
        shared.file.sync_all()?;
        Ok(at + index.len() as u64)
    }
}

fn work(shared: &Shared, take: &Mutex<Receiver<Job>>) {
    loop {
        let job = take.lock().expect("nobody panics with it").recv();
        let Ok(Job { at, mut content }) = job else {
            return;
        };
        let done = seal(&shared.cipher, at, content.bytes()).and_then(|seal| {
            // With what is behind it in the last block, which is nothing yet.
            shared
                .file
                .write_all_at(content.all_used(), at)
                .context("cannot write to the disk")?;
            let mut seals = shared.seals.lock().expect("nobody panics with it");
            seals.insert(at, seal);
            Ok(())
        });
        if let Err(error) = done {
            let mut first = shared.error.lock().expect("nobody panics with it");
            first.get_or_insert(error);
        }
    }
}

impl Buffer {
    fn all_used(&mut self) -> &mut [u8] {
        let used = self.len.next_multiple_of(BLOCK);
        let len = self.len;
        let all = &mut self.all()[..used];
        all[len..].fill(0);
        all
    }
}

/// A file that is read.
pub struct Reader {
    file: File,
    cipher: LessSafeKey,
    index: Index,
}

impl Reader {
    pub fn open(path: &Path, key: &Key) -> Result<Reader> {
        let file = open_file(path, File::options().read(true)).context("cannot read the game")?;
        let mut head = Buffer::new(BLOCK);
        file.read_exact_at(head.all(), 0).context(DAMAGED)?;
        let head = head.all();
        ensure!(&head[..16] == MAGIC, DAMAGED);
        let number = |at: usize| u64::from_le_bytes(head[at..at + 8].try_into().unwrap());
        let (at, len) = (number(16), number(24) as usize);
        let sealed: Seal = head[32..48].try_into().unwrap();
        let salt: Key = head[48..80].try_into().unwrap();
        ensure!(len as u64 <= file.metadata()?.len(), DAMAGED);
        let mut reader = Reader {
            file,
            cipher: cipher(key, &salt)?,
            index: Index::new(),
        };
        let mut index = reader.piece(at, len, sealed)?;
        reader.index = serde_json::from_slice(index.bytes())?;
        Ok(reader)
    }

    fn piece(&self, at: u64, len: usize, seal: Seal) -> Result<Buffer> {
        let mut content = Buffer::new(len);
        self.file
            .read_exact_at(content.all(), at)
            .context(DAMAGED)?;
        content.len = len;
        open(&self.cipher, at, seal, content.bytes())?;
        Ok(content)
    }

    pub fn has(&self, stream: &str) -> bool {
        self.index.contains_key(stream)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.index.keys().map(String::as_str)
    }

    /// Give the pieces of a stream to `to`, in order. Some are read ahead at the
    /// same time.
    pub fn read(&self, stream: &str, mut to: impl FnMut(&[u8]) -> Result<bool>) -> Result<()> {
        let pieces = self.index.get(stream).context(DAMAGED)?;
        for some in pieces.chunks(WORKERS) {
            let read = |it: &Piece| self.piece(it.at, it.len as usize, it.seal);
            let contents: Vec<Result<Buffer>> = match some {
                [one] => vec![read(one)],
                _ => std::thread::scope(|scope| {
                    let read = &read;
                    let all: Vec<_> = some
                        .iter()
                        .map(|it| scope.spawn(move || read(it)))
                        .collect();
                    all.into_iter()
                        .map(|it| it.join().unwrap_or_else(|_| Err(anyhow!(DAMAGED))))
                        .collect()
                }),
            };
            for content in contents {
                if !to(content?.bytes())? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    pub fn bytes(&self, stream: &str) -> Result<Vec<u8>> {
        let mut all = Vec::new();
        self.read(stream, |piece| {
            all.extend_from_slice(piece);
            Ok(true)
        })?;
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(path: &Path, key: &Key) -> Vec<u8> {
        let big: Vec<u8> = (0..5 * PIECE + 77).map(|i| (i / 3) as u8).collect();
        let mut out = Writer::new(path, key).unwrap();
        out.add_bytes("big", &big).unwrap();
        out.add_bytes("word", b"a secret word").unwrap();
        out.add_bytes("nothing", b"").unwrap();
        out.finish().unwrap();
        big
    }

    #[test]
    fn what_was_written_is_read_and_is_not_plain_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game");
        let big = written(&path, &[7; 32]);
        let reader = Reader::open(&path, &[7; 32]).unwrap();
        assert_eq!(reader.bytes("word").unwrap(), b"a secret word");
        assert_eq!(reader.bytes("nothing").unwrap(), b"");
        assert!(reader.bytes("big").unwrap() == big);
        assert!(!reader.has("other"));
        let raw = std::fs::read(&path).unwrap();
        for plain in [&b"secret"[..], b"word", &big[..64]] {
            assert!(!raw.windows(plain.len()).any(|it| it == plain));
        }
        assert!(Reader::open(&path, &[8; 32]).is_err(), "another key");
    }

    /// A game is written once more with its key when its programs did not stop at a good
    /// moment. Whoever has both files must not learn what differs in them.
    #[test]
    fn two_files_with_one_key_are_not_encrypted_alike() {
        let dir = tempfile::tempdir().unwrap();
        let content = |name: &str| {
            let path = dir.path().join(name);
            let mut out = Writer::new(&path, &[7; 32]).unwrap();
            out.add_bytes("one", &[0; BLOCK]).unwrap();
            out.finish().unwrap();
            assert!(Reader::open(&path, &[7; 32]).unwrap().has("one"));
            std::fs::read(&path).unwrap()[BLOCK..2 * BLOCK].to_vec()
        };
        assert!(content("first") != content("second"));
    }

    /// Whatever changes in the file, nothing wrong is ever read from it.
    #[test]
    fn a_damaged_file_is_never_read_as_something_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game");
        let big = written(&path, &[7; 32]);
        let good = std::fs::read(&path).unwrap();
        let all = |path: &Path| -> Result<(Vec<u8>, Vec<u8>)> {
            let reader = Reader::open(path, &[7; 32])?;
            Ok((reader.bytes("big")?, reader.bytes("word")?))
        };
        let mut seen = 0;
        for at in (0..good.len())
            .step_by(100_003)
            .chain([20, 40, good.len() - 5000])
        {
            let mut bad = good.clone();
            bad[at] ^= 1;
            std::fs::write(&path, &bad).unwrap();
            match all(&path) {
                Ok(read) => assert!(read == (big.clone(), b"a secret word".to_vec())),
                Err(_) => seen += 1,
            }
        }
        assert!(seen > 50, "{seen}");
        for size in [0, 100, BLOCK, good.len() / 2] {
            std::fs::write(&path, &good[..size]).unwrap();
            assert!(all(&path).is_err(), "{size}");
        }
    }
}
