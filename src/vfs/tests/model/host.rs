//! The same operations on the host's Linux, in a folder on `/dev/shm` (or
//! `$VFS_ORACLE_DIR`, to try another file system). Memory, because ext4
//! flushes on every truncate and rename over a file, which takes this test
//! from about a second to tens of seconds on a disk.

use super::ops::{Op, Outcome, World, PADDING, SLOTS};
use crate::vfs::open::flags::*;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const EBADF: i32 = 9;
const MEMORY_DIR: &str = "/dev/shm";

/// Where the runs make their folders.
fn oracle_dir() -> String {
    std::env::var("VFS_ORACLE_DIR").unwrap_or_else(|_| {
        let base = if Path::new(MEMORY_DIR).is_dir() {
            MEMORY_DIR
        } else {
            concat!(env!("CARGO_MANIFEST_DIR"), "/target")
        };
        format!("{base}/lobster-vfs-oracle")
    })
}

pub struct Host {
    run: PathBuf,
    base: String,
    open: [Option<File>; SLOTS],
}

fn stat_of(meta: Metadata) -> Outcome {
    let size = if meta.is_dir() { 0 } else { meta.size() };
    Outcome::Stat(meta.mode(), meta.nlink(), size)
}

fn umask() -> u32 {
    let status = fs::read_to_string("/proc/self/status").expect("status");
    let line = status.lines().find_map(|l| l.strip_prefix("Umask:"));
    u32::from_str_radix(line.expect("Umask line").trim(), 8).expect("octal")
}

/// Give every directory back its permissions so that it can be removed.
fn unlock(dir: &Path) {
    let _ = fs::set_permissions(dir, Permissions::from_mode(0o755));
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            unlock(&entry.path());
        }
    }
}

/// `struct timespec`.
#[repr(C)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

const AT_FDCWD: i32 = -100;
const UTIME_NOW: i64 = 0x3fff_ffff;

extern "C" {
    fn utimensat(dir: i32, path: *const u8, times: *const Timespec, flags: i32) -> i32;
    fn truncate(path: *const u8, length: i64) -> i32;
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn terminated(path: &str) -> Vec<u8> {
    [path.as_bytes(), b"\0"].concat()
}

fn utimes(path: &str, at: Option<u64>) -> io::Result<()> {
    let time = || match at {
        Some(seconds) => Timespec {
            seconds: seconds as i64,
            nanoseconds: 0,
        },
        None => Timespec {
            seconds: 0,
            nanoseconds: UTIME_NOW,
        },
    };
    let (path, times) = (terminated(path), [time(), time()]);
    // SAFETY: the path is NUL-terminated and `times` has the two entries the
    // call reads; both live until it returns.
    checked(unsafe { utimensat(AT_FDCWD, path.as_ptr(), times.as_ptr(), 0) })
}

fn truncate_path(path: &str, length: u64) -> io::Result<()> {
    let path = terminated(path);
    // SAFETY: the path is NUL-terminated and lives until the call returns.
    checked(unsafe { truncate(path.as_ptr(), length as i64) })
}

fn open_flags(path: &str, flags: u32) -> io::Result<File> {
    let access = flags & O_ACCMODE;
    OpenOptions::new()
        .read(access != O_WRONLY)
        .write(access != O_RDONLY)
        .mode(0o666)
        .custom_flags((flags & !O_ACCMODE) as i32)
        .open(path)
}

fn list(path: &str) -> io::Result<Outcome> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        names.push(entry?.file_name().into_vec());
    }
    names.sort();
    Ok(Outcome::Names(names))
}

impl Host {
    pub fn new(seed: u64) -> Self {
        let parent = oracle_dir();
        let run = PathBuf::from(format!("{parent}/{}-{seed}", std::process::id()));
        let mut base = run.clone();
        base.extend(PADDING);
        fs::create_dir_all(&base).expect("sandbox");
        let mut dir = base.clone();
        for _ in PADDING {
            fs::set_permissions(&dir, Permissions::from_mode(0o755)).expect("mode");
            dir.pop();
        }
        Host {
            base: base.to_str().expect("utf-8 path").into(),
            run,
            open: Default::default(),
        }
    }

    /// The user, group and `umask` this process creates files with.
    pub fn identity(&self) -> (u32, u32, u32) {
        let meta = fs::metadata(&self.base).expect("sandbox");
        (meta.uid(), meta.gid(), umask())
    }

    fn full(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    fn name_op(&mut self, op: &Op) -> io::Result<Outcome> {
        match op {
            Op::Mkdir(p) => fs::DirBuilder::new().mode(0o777).create(self.full(p))?,
            Op::Rmdir(p) => fs::remove_dir(self.full(p))?,
            Op::Unlink(p) => fs::remove_file(self.full(p))?,
            Op::Rename(a, b) => fs::rename(self.full(a), self.full(b))?,
            Op::Link(a, b) => fs::hard_link(self.full(a), self.full(b))?,
            Op::Symlink(target, p) => std::os::unix::fs::symlink(target, self.full(p))?,
            Op::Readlink(p) => {
                let target = fs::read_link(self.full(p))?;
                return Ok(Outcome::Data(target.as_os_str().as_bytes().to_vec()));
            }
            Op::Stat(p, true) => return fs::metadata(self.full(p)).map(stat_of),
            Op::Stat(p, false) => return fs::symlink_metadata(self.full(p)).map(stat_of),
            Op::Readdir(p) => return list(&self.full(p)),
            Op::Chmod(p, mode) => fs::set_permissions(self.full(p), Permissions::from_mode(*mode))?,
            Op::Chown(p, uid, gid) => {
                let (own_uid, own_gid, _) = self.identity();
                let (uid, gid) = (uid.id(own_uid), gid.id(own_gid));
                std::os::unix::fs::chown(self.full(p), uid, gid)?
            }
            Op::Utimes(p, at) => utimes(&self.full(p), *at)?,
            Op::Truncate(p, size) => truncate_path(&self.full(p), *size)?,
            _ => return self.file_op(op),
        }
        Ok(Outcome::Done)
    }

    fn file_op(&mut self, op: &Op) -> io::Result<Outcome> {
        if let Op::Open(slot, path, flags) = op {
            let file = open_flags(&self.full(path), *flags)?;
            self.open[*slot] = Some(file);
            return Ok(Outcome::Done);
        }
        let bad = || io::Error::from_raw_os_error(EBADF);
        if let Op::Close(slot) = op {
            self.open[*slot].take().ok_or_else(bad)?;
            return Ok(Outcome::Done);
        }
        let slot = match op {
            Op::Read(s, ..) | Op::Write(s, ..) | Op::Pread(s, ..) | Op::Pwrite(s, ..) => *s,
            Op::Seek(s, ..) | Op::Ftruncate(s, ..) | Op::Fstat(s) => *s,
            _ => unreachable!("handled by the callers"),
        };
        io_op(self.open[slot].as_ref().ok_or_else(bad)?, op)
    }
}

fn io_op(mut file: &File, op: &Op) -> io::Result<Outcome> {
    let data = |mut buf: Vec<u8>, n: usize| {
        buf.truncate(n);
        Outcome::Data(buf)
    };
    Ok(match op {
        Op::Read(_, len) => {
            let mut buf = vec![0; *len];
            let n = file.read(&mut buf)?;
            data(buf, n)
        }
        Op::Write(_, byte, len) => Outcome::Num(file.write(&vec![*byte; *len])? as u64),
        Op::Pread(_, at, len) => {
            let mut buf = vec![0; *len];
            let n = file.read_at(&mut buf, *at)?;
            data(buf, n)
        }
        Op::Pwrite(_, at, byte, len) => {
            Outcome::Num(file.write_at(&vec![*byte; *len], *at)? as u64)
        }
        Op::Seek(..) if file.metadata()?.is_dir() => Outcome::Done,
        Op::Seek(_, offset, whence) => {
            let to = match whence {
                0 => SeekFrom::Start(*offset as u64),
                1 => SeekFrom::Current(*offset),
                _ => SeekFrom::End(*offset),
            };
            Outcome::Num(file.seek(to)?)
        }
        Op::Ftruncate(_, size) => {
            file.set_len(*size)?;
            Outcome::Done
        }
        _ => stat_of(file.metadata()?),
    })
}

impl World for Host {
    fn apply(&mut self, op: &Op) -> Outcome {
        self.name_op(op)
            .unwrap_or_else(|e| Outcome::Err(e.raw_os_error().unwrap_or(-1)))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // A failed comparison keeps the folder to look at.
        if !std::thread::panicking() {
            unlock(&self.run);
            let _ = fs::remove_dir_all(&self.run);
        }
    }
}
