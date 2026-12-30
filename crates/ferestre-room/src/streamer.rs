//! What CRIU says when it writes its files to pipes and reads them from pipes
//! (`criu/img-streamer.c`): it names each file over a socket, and sends one end
//! of a new pipe after it.

use crate::store::{Buffer, Reader, Writer, PIECE};
use anyhow::{bail, ensure, Context, Result};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The name of the next file, as protobuf has it: one field with a string. `None`
/// once CRIU has them all.
fn asked(mut from: &UnixStream) -> Result<Option<String>> {
    let mut size = [0; 4];
    match from.read_exact(&mut size) {
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        done => done?,
    }
    let size = u32::from_le_bytes(size) as usize;
    ensure!((2..128).contains(&size), "CRIU asked for something else");
    let mut said = vec![0; size];
    from.read_exact(&mut said)?;
    ensure!(
        said[0] == 0x0a && usize::from(said[1]) == size - 2,
        "CRIU asked for something else"
    );
    Ok(Some(String::from_utf8(said.split_off(2))?))
}

fn pipe_end(from: &UnixStream) -> Result<File> {
    let mut byte = [0u8; 1];
    let mut part = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 8];
    // Safety: the message points to `part` and `control`, which outlive the call,
    // and the descriptor that comes is new and ours.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control);
        let got = libc::recvmsg(from.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC);
        ensure!(got == 1, "CRIU sent no pipe");
        let head = libc::CMSG_FIRSTHDR(&message);
        ensure!(
            !head.is_null()
                && (*head).cmsg_type == libc::SCM_RIGHTS
                && (*head).cmsg_len >= libc::CMSG_LEN(4) as usize,
            "CRIU sent no pipe"
        );
        let fd = std::ptr::read_unaligned(libc::CMSG_DATA(head).cast::<i32>());
        // As large as a user may have it. It works with less.
        libc::fcntl(fd, libc::F_SETPIPE_SZ, PIECE as i32);
        Ok(File::from_raw_fd(fd))
    }
}

struct Stream {
    name: String,
    from: File,
    content: Buffer,
}

/// Write to `to` all that CRIU has, until it hangs up.
pub fn capture(socket: UnixStream, to: &mut Writer) -> Result<()> {
    let mut socket = Some(socket);
    let mut open: Vec<Stream> = Vec::new();
    while socket.is_some() || !open.is_empty() {
        // Without the pipes CRIU gives up, and the game goes on.
        ensure!(to.is_well(), "cannot write to the disk");
        let fds = open.iter().map(|it| it.from.as_raw_fd());
        let fds = fds.chain(socket.iter().map(|it| it.as_raw_fd()));
        let mut poll: Vec<libc::pollfd> = fds
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // Safety: as many entries as it says, which are ours.
        unsafe { libc::poll(poll.as_mut_ptr(), poll.len() as libc::nfds_t, -1) };
        let is_asked = poll.len() > open.len() && poll[open.len()].revents != 0;
        for i in (0..open.len()).rev().filter(|i| poll[*i].revents != 0) {
            let stream = &mut open[i];
            let len = stream.content.len;
            let got = stream.from.read(&mut stream.content.all()[len..])?;
            stream.content.len += got;
            if stream.content.len == PIECE || got == 0 {
                let next = Buffer::new(if got == 0 { 0 } else { PIECE });
                to.add(&stream.name, std::mem::replace(&mut stream.content, next))?;
            }
            if got == 0 {
                open.remove(i);
            }
        }
        if let Some(from) = socket.as_ref().filter(|_| is_asked) {
            match asked(from)? {
                None => socket = None,
                Some(name) => open.push(Stream {
                    from: pipe_end(from)?,
                    name,
                    content: Buffer::new(PIECE),
                }),
            }
        }
    }
    Ok(())
}

/// The first thing that went wrong while CRIU was given its files. It may take a
/// file that ends early for a short one, so it must be asked for this before the
/// game goes on.
#[derive(Clone, Default)]
pub struct Trouble(Arc<Mutex<Option<String>>>, Arc<AtomicBool>);

impl Trouble {
    pub fn note(&self, error: &anyhow::Error) {
        self.1.store(true, Ordering::SeqCst);
        let mut first = self.0.lock().expect("nobody panics with it");
        first.get_or_insert(format!("{error:#}"));
    }

    pub fn is_there(&self) -> bool {
        self.1.load(Ordering::SeqCst)
    }

    pub fn what(&self) -> Option<String> {
        self.0.lock().expect("nobody panics with it").clone()
    }
}

/// Give CRIU all that it asks for, until it hangs up.
pub fn serve(socket: UnixStream, from: Arc<Reader>, trouble: &Trouble) -> Result<()> {
    while let Some(name) = asked(&socket)? {
        let is_there = from.has(&name);
        // One field with a yes or a no.
        (&socket).write_all(&[2, 0, 0, 0, 8, u8::from(is_there)])?;
        if !is_there {
            continue;
        }
        let mut to = pipe_end(&socket)?;
        let (from, trouble) = (Arc::clone(&from), trouble.clone());
        std::thread::spawn(move || {
            let sent = from.read(&name, |piece| match to.write_all(piece) {
                Ok(()) => Ok(true),
                // It has read what it wanted.
                Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(false),
                Err(error) => bail!(error),
            });
            if let Err(error) = sent.with_context(|| format!("reading {name}")) {
                trouble.note(&error);
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys;

    fn ask(to: &UnixStream, name: &str) {
        let mut said = (name.len() as u32 + 2).to_le_bytes().to_vec();
        said.extend([0x0a, name.len() as u8]);
        said.extend(name.as_bytes());
        let mut to = to;
        to.write_all(&said).unwrap();
    }

    fn send(to: &UnixStream, file: &File) {
        let mut byte = [0u8];
        let mut part = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut control = [0u64; 3];
        // Safety: as in `pipe_end`.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut part;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = std::mem::size_of_val(&control);
            let head = libc::CMSG_FIRSTHDR(&message);
            (*head).cmsg_level = libc::SOL_SOCKET;
            (*head).cmsg_type = libc::SCM_RIGHTS;
            (*head).cmsg_len = libc::CMSG_LEN(4) as usize;
            std::ptr::write_unaligned(libc::CMSG_DATA(head).cast(), file.as_raw_fd());
            assert_eq!(libc::sendmsg(to.as_raw_fd(), &message, 0), 1);
        }
    }

    #[test]
    fn what_criu_writes_it_reads_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game");
        let big: Vec<u8> = (0..3 * PIECE + 5).map(|i| (i / 7) as u8).collect();
        let mut writer = Writer::new(&path, &[1; 32]).unwrap();
        let (criu, ours) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut both = Vec::new();
                for name in ["pages-1.img", "core-1.img"] {
                    let (from, to) = sys::pipe().unwrap();
                    ask(&criu, name);
                    send(&criu, &from);
                    both.push(to);
                }
                both[1].write_all(b"small").unwrap();
                both[0].write_all(&big).unwrap();
                criu.shutdown(std::net::Shutdown::Both).unwrap();
            });
            capture(ours, &mut writer).unwrap();
        });
        writer.finish().unwrap();

        let reader = Arc::new(Reader::open(&path, &[1; 32]).unwrap());
        let trouble = Trouble::default();
        let (criu, ours) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| serve(ours, reader, &trouble).unwrap());
            let mut answer = [0; 6];
            ask(&criu, "nothing.img");
            (&criu).read_exact(&mut answer).unwrap();
            assert_eq!(answer, [2, 0, 0, 0, 8, 0]);
            ask(&criu, "pages-1.img");
            (&criu).read_exact(&mut answer).unwrap();
            assert_eq!(answer[5], 1);
            let (mut from, to) = sys::pipe().unwrap();
            send(&criu, &to);
            drop(to);
            let mut read = Vec::new();
            from.read_to_end(&mut read).unwrap();
            assert!(read == big);
            criu.shutdown(std::net::Shutdown::Both).unwrap();
        });
        assert!(!trouble.is_there());
    }
}
