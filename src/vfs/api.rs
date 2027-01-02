//! Thin path-based and FD-based compatibility API over the global [`Vfs`].
//!
//! Apps and kernel subsystems call these helpers without holding raw node IDs
//! or `static mut` pointers. Regular-file [`write_file`] is crash-safe: it
//! writes a sibling `.tmp` file, calls `sync_all`, closes it, and atomically
//! renames it over the target.

use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::cred::Cred;
use crate::vfs::devfs::DevFs;
use crate::vfs::fdtable::FdTable;
use crate::vfs::file::{File, Whence};
use crate::vfs::inode::{FileSystem, RenameMode};
use crate::vfs::mount::MountFlags;
pub use crate::vfs::open::flags::{
    O_APPEND, O_CREAT, O_DIRECTORY, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY,
};
use crate::vfs::page::HeapFrames;
use crate::vfs::path::Ctx;
use crate::vfs::procfs::{ProcEntry, ProcFs, ProcProvider};
use crate::vfs::sysfs::SysFs;
use crate::vfs::tmpfs::{Limits, TmpFs};
use crate::vfs::types::{Clock, Errno, FileKind, Result, Stat, StatFs};
use crate::vfs::Vfs;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Owned directory entry returned by [`list_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiDirEntry {
    pub ino: u64,
    pub kind: FileKind,
    pub name: Vec<u8>,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    pub is_dir: bool,
}

impl ApiDirEntry {
    /// UTF-8 view of the entry name.
    pub fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("")
    }
}

/// Legacy compatibility cap constant (new VFS has no 512 KiB file limit).
pub const MAX_FILE_DATA: usize = 524_288;

/// Convenience alias for callers migrating from legacy `fs::vfs::DirEntry`.
pub type DirEntry = ApiDirEntry;
/// Convenience alias for callers migrating from legacy `fs::vfs::VfsError`.
pub type VfsError = Errno;

/// Legacy compatibility alias for `FileKind`.
pub type FileType = FileKind;

/// Translate a path through the persistent prefix map (`/home` -> `/sd/home`, etc.).
fn map_path(path: &str) -> Cow<'_, str> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::fs::prefix_map::rewrite(path)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        Cow::Borrowed(path)
    }
}

/// Default page-cache limit for the global VFS (16 MiB).
const DEFAULT_CACHE_BYTES: u64 = 16 * 1024 * 1024;
/// Default mode for directories created via the compatibility API.
const DEFAULT_DIR_MODE: u32 = 0o755;
/// Default mode for files created via the compatibility API.
const DEFAULT_FILE_MODE: u32 = 0o644;
/// Default tmpfs limit (64 MiB).
const DEFAULT_TMPFS_BYTES: u64 = 64 * 1024 * 1024;
/// Default tmpfs inode limit.
const DEFAULT_TMPFS_INODES: u64 = 65_536;
/// Default FD limit for the global compatibility table.
const DEFAULT_FD_LIMIT: usize = 1024;
/// Default page size in bytes.
const PAGE_BYTES: u64 = 4096;
const READ_CHUNK: usize = 64 * 1024;

/// Monotonic counter for unique atomic-write temporary file names.
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Clock backing the global page cache.
struct SystemClock {
    ticks: AtomicU64,
}

impl SystemClock {
    fn new() -> Self {
        Self {
            ticks: AtomicU64::new(0),
        }
    }
}

impl Clock for SystemClock {
    fn now_ns(&self) -> u64 {
        self.ticks.fetch_add(1_000_000, Ordering::Relaxed)
    }
}

/// Minimal `/proc` provider for the global VFS.
struct DefaultProcProvider;

impl ProcProvider for DefaultProcProvider {
    fn list(&self) -> Vec<ProcEntry> {
        vec![
            ProcEntry {
                name: String::from("version"),
                ino: 2,
                kind: FileKind::Regular,
            },
            ProcEntry {
                name: String::from("uptime"),
                ino: 3,
                kind: FileKind::Regular,
            },
            ProcEntry {
                name: String::from("thermal"),
                ino: 4,
                kind: FileKind::Regular,
            },
            ProcEntry {
                name: String::from("rtc"),
                ino: 5,
                kind: FileKind::Regular,
            },
        ]
    }

    fn generate(&self, _ino: u64, name: &str) -> Result<Vec<u8>> {
        match name {
            "version" => Ok(b"LobsterOS 0.1.0\n".to_vec()),
            "uptime" => Ok(b"0.00 0.00\n".to_vec()),
            "thermal" => Ok(format_thermal()),
            "rtc" => Ok(format_rtc()),
            _ => Err(Errno::ENOENT),
        }
    }
}

fn format_thermal() -> Vec<u8> {
    #[cfg(target_arch = "aarch64")]
    {
        if let Some(mc) = crate::drivers::pi5::read_temp_mc() {
            return alloc::format!("{}\n", mc).into_bytes();
        }
    }
    b"unavailable\n".to_vec()
}

fn format_rtc() -> Vec<u8> {
    #[cfg(target_arch = "aarch64")]
    {
        if let Some(secs) = crate::drivers::pi5::boot_rtc_secs() {
            return alloc::format!("{}\n", secs).into_bytes();
        }
    }
    b"unavailable\n".to_vec()
}

/// Global VFS state behind a spinlock (no `static mut`).
struct GlobalVfs {
    vfs: Arc<Vfs>,
    ctx: Ctx,
    fds: FdTable,
}

static GLOBAL: Spinlock<Option<GlobalVfs>> = Spinlock::new(None);

/// Default boot directories created under tmpfs root.
const BOOT_DIRS: &[&str] = &[
    "/tmp",
    "/etc",
    "/var",
    "/home",
    "/home/user",
    "/bin",
    "/sd",
    "/proc",
    "/dev",
    "/sys",
];

/// Initialize (or reset) the global VFS with tmpfs at `/` and virtual FS mounts.
pub fn init() {
    let clock = Arc::new(SystemClock::new());
    let frames = Box::new(HeapFrames::new((DEFAULT_CACHE_BYTES / PAGE_BYTES) as usize));
    let cache = PageCache::with_limit(frames, clock, DEFAULT_CACHE_BYTES);
    let limits = Limits {
        pages: DEFAULT_TMPFS_BYTES / 4096,
        inodes: DEFAULT_TMPFS_INODES,
    };
    let root_fs = TmpFs::new(cache.clone(), limits, 0o755);
    let Ok(vfs) = Vfs::new(
        cache.clone(),
        root_fs,
        MountFlags::default(),
        crate::vfs::DEFAULT_DENTRY_LIMIT,
    ) else {
        return;
    };
    let vfs = Arc::new(vfs);
    let ctx = vfs.context(Cred::root());
    for dir in BOOT_DIRS {
        let _ = vfs.mkdir(&ctx, ctx.path(*dir), DEFAULT_DIR_MODE);
    }
    mount_virtual(&vfs, &ctx, cache);
    *GLOBAL.lock() = Some(GlobalVfs {
        vfs,
        ctx,
        fds: FdTable::new(DEFAULT_FD_LIMIT),
    });
}

fn mount_virtual(vfs: &Vfs, ctx: &Ctx, cache: Arc<PageCache>) {
    let proc_fs = ProcFs::new(cache.clone(), Arc::new(DefaultProcProvider));
    let _ = vfs.mount(ctx, ctx.path("/proc"), proc_fs, MountFlags::default());
    let dev_fs = DevFs::new(cache.clone());
    let _ = vfs.mount(ctx, ctx.path("/dev"), dev_fs, MountFlags::default());
    let sys_fs = SysFs::new(cache);
    let _ = vfs.mount(ctx, ctx.path("/sys"), sys_fs, MountFlags::default());
}

/// Mount an external filesystem (such as ext2 on the boot disk) at `path`.
pub fn mount_fs(path: &str, fs: Arc<dyn FileSystem>, flags: MountFlags) -> Result<()> {
    let (vfs, ctx) = snapshot()?;
    let _ = vfs.mkdir(&ctx, ctx.path(path), DEFAULT_DIR_MODE);
    vfs.mount(&ctx, ctx.path(path), fs, flags)
}

/// Clone the global `(Vfs, Ctx)` handle without holding `GLOBAL` across I/O.
fn snapshot() -> Result<(Arc<Vfs>, Ctx)> {
    let guard = GLOBAL.lock();
    let Some(state) = guard.as_ref() else {
        return Err(Errno::ENODEV);
    };
    Ok((state.vfs.clone(), state.ctx.clone()))
}

/// Return the global [`PageCache`] if initialized.
pub fn page_cache() -> Option<Arc<PageCache>> {
    GLOBAL.lock().as_ref().map(|g| g.vfs.cache.clone())
}

/// Ensure `/home/user` and `/home/user/welcome.txt` exist.
pub fn bootstrap_home() {
    let _ = create_dir("/home/user");
    let _ = write_file_if_missing("/home/user/welcome.txt", b"Welcome to LobsterOS!\n");
}

/// Convert `ENOENT` to `Ok(T::default())`.
pub fn missing_as_empty<T: Default>(err: Errno) -> Result<T> {
    if err == Errno::ENOENT {
        Ok(T::default())
    } else {
        Err(err)
    }
}

/// Resolve `path` and return its inode number.
pub fn resolve_path(path: &str) -> Result<u64> {
    stat(path).map(|s| s.ino).ok_or(Errno::ENOENT)
}

/// Return `true` if `path` exists in the global VFS.
pub fn exists(path: &str) -> bool {
    stat(path).is_some()
}

/// Return `true` if `path` exists and is a directory.
pub fn is_dir(path: &str) -> bool {
    stat(path).is_some_and(|s| s.mode & 0o170000 == FileKind::Directory.mode_bits())
}

/// Return metadata for `path`, or `None` if it does not exist.
pub fn stat(path: &str) -> Option<Stat> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot().ok()?;
    let loc = vfs.resolve(&ctx, ctx.path(mapped.as_ref()), true).ok()?;
    let inode = loc.inode().ok()?;
    Some(inode.stat())
}

/// List directory entries at `path`.
pub fn list_dir(path: &str) -> Result<Vec<ApiDirEntry>> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let file = vfs.open(&ctx, ctx.path(mapped.as_ref()), O_RDONLY | O_DIRECTORY, 0)?;
    let mut out = Vec::new();
    file.readdir(|entry| {
        if entry.name != b"." && entry.name != b".." {
            out.push(ApiDirEntry {
                ino: entry.ino,
                kind: entry.kind,
                name: entry.name.to_vec(),
                size: 0,
                uid: 0,
                gid: 0,
                is_dir: entry.kind == FileKind::Directory,
            });
        }
        true
    })?;
    Ok(out)
}

/// Read the entire contents of `path`.
pub fn read_file(path: &str) -> Result<Vec<u8>> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let file = vfs.open(&ctx, ctx.path(mapped.as_ref()), O_RDONLY, 0)?;
    let mut data = Vec::new();
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
    }
    Ok(data)
}

/// Whether `path` lives on a virtual filesystem where temp+rename is invalid.
fn is_virtual_path(path: &str) -> bool {
    path.starts_with("/proc/") || path.starts_with("/dev/") || path.starts_with("/sys/")
}

/// Split `path` into `(parent_dir, file_name)`.
fn split_parent(path: &str) -> Result<(&str, &str)> {
    let trimmed = path.trim_end_matches('/');
    let Some(pos) = trimmed.rfind('/') else {
        return Err(Errno::EINVAL);
    };
    let parent = if pos == 0 { "/" } else { &trimmed[..pos] };
    let name = &trimmed[pos + 1..];
    if name.is_empty() || name == "." || name == ".." {
        return Err(Errno::EINVAL);
    }
    Ok((parent, name))
}

/// Write `data` directly to `path` (truncating any existing content).
pub fn write_file_direct(path: &str, data: &[u8]) -> Result<usize> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let file = vfs.open(
        &ctx,
        ctx.path(mapped.as_ref()),
        O_WRONLY | O_CREAT | O_TRUNC,
        DEFAULT_FILE_MODE,
    )?;
    write_all(&file, data)?;
    file.fsync()?;
    Ok(data.len())
}

fn write_all(file: &File, data: &[u8]) -> Result<()> {
    let mut written = 0;
    while written < data.len() {
        let n = file.write(&data[written..])?;
        if n == 0 {
            return Err(Errno::EIO);
        }
        written += n;
    }
    Ok(())
}

/// Crash-safe atomic file write: write a sibling `.tmp` file, sync, close, and
/// rename over `path`. Falls back to direct write for `/proc`, `/dev`, `/sys`.
pub fn write_file(path: &str, data: &[u8]) -> Result<usize> {
    if is_virtual_path(path) {
        return write_file_direct(path, data);
    }
    let mapped = map_path(path);
    let path = mapped.as_ref();
    let (vfs, ctx) = snapshot()?;
    let (parent, name) = split_parent(path)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = if name.len() < 200 {
        format!(".{}.{}.tmp", name, seq)
    } else {
        format!(".lobster.{}.tmp", seq)
    };
    let tmp_path = if parent == "/" {
        format!("/{}", tmp_name)
    } else {
        format!("{}/{}", parent, tmp_name)
    };
    let file = vfs.open(
        &ctx,
        ctx.path(&tmp_path),
        O_WRONLY | O_CREAT | O_TRUNC | O_EXCL,
        DEFAULT_FILE_MODE,
    )?;
    let res = write_all(&file, data).and_then(|()| file.fsync());
    drop(file);
    if let Err(e) = res {
        let _ = vfs.unlink(&ctx, ctx.path(&tmp_path));
        return Err(e);
    }
    if let Err(e) = vfs.rename(
        &ctx,
        ctx.path(&tmp_path),
        ctx.path(path),
        RenameMode::Replace,
    ) {
        let _ = vfs.unlink(&ctx, ctx.path(&tmp_path));
        return Err(e);
    }
    let _ = vfs.sync();
    Ok(data.len())
}

/// Write `data` only if `path` does not already exist.
pub fn write_file_if_missing(path: &str, data: &[u8]) -> Result<bool> {
    if exists(path) {
        return Ok(false);
    }
    write_file(path, data)?;
    Ok(true)
}

/// Write `data` only if `path` is missing or its contents differ.
pub fn write_file_if_changed(path: &str, data: &[u8]) -> Result<bool> {
    if let Ok(existing) = read_file(path) {
        if existing == data {
            return Ok(false);
        }
    }
    write_file(path, data)?;
    Ok(true)
}

/// Create a single directory at `path`.
pub fn mkdir(path: &str) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    vfs.mkdir(&ctx, ctx.path(mapped.as_ref()), DEFAULT_DIR_MODE)
}

/// Create a directory at `path` (idempotent if it already exists).
pub fn create_dir(path: &str) -> Result<()> {
    match mkdir(path) {
        Ok(()) | Err(Errno::EEXIST) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Create an empty regular file at `path`.
pub fn create_file(path: &str) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let _ = vfs.open(
        &ctx,
        ctx.path(mapped.as_ref()),
        O_WRONLY | O_CREAT,
        DEFAULT_FILE_MODE,
    )?;
    Ok(())
}

/// Alias for [`create_file`].
pub fn create(path: &str) -> Result<()> {
    create_file(path)
}

/// Remove a file or empty directory at `path`.
pub fn remove(path: &str) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    match vfs.unlink(&ctx, ctx.path(mapped.as_ref())) {
        Ok(()) => Ok(()),
        Err(Errno::EISDIR) => vfs.rmdir(&ctx, ctx.path(mapped.as_ref())),
        Err(e) => Err(e),
    }
}

/// Unlink a non-directory at `path`.
pub fn unlink(path: &str) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    vfs.unlink(&ctx, ctx.path(mapped.as_ref()))
}

/// Atomically rename `src` to `dst`.
pub fn rename(src: &str, dst: &str) -> Result<()> {
    let src_m = map_path(src);
    let dst_m = map_path(dst);
    let (vfs, ctx) = snapshot()?;
    vfs.rename(
        &ctx,
        ctx.path(src_m.as_ref()),
        ctx.path(dst_m.as_ref()),
        RenameMode::Replace,
    )
}

/// Create a symbolic link at `link_path` pointing to `target`.
pub fn symlink(target: &str, link_path: &str) -> Result<()> {
    let mapped = map_path(link_path);
    let (vfs, ctx) = snapshot()?;
    vfs.symlink(&ctx, target.as_bytes(), ctx.path(mapped.as_ref()))
}

/// Read the target of symbolic link `path`.
pub fn readlink(path: &str) -> Result<String> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let bytes = vfs.readlink(&ctx, ctx.path(mapped.as_ref()))?;
    String::from_utf8(bytes).map_err(|_| Errno::EIO)
}

/// Create a hard link at `dst` pointing to `src`.
pub fn link(src: &str, dst: &str) -> Result<()> {
    let src_m = map_path(src);
    let dst_m = map_path(dst);
    let (vfs, ctx) = snapshot()?;
    vfs.link(
        &ctx,
        ctx.path(src_m.as_ref()),
        ctx.path(dst_m.as_ref()),
        false,
    )
}

/// Change permission bits of `path`.
pub fn chmod(path: &str, mode: u32) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let loc = vfs.resolve(&ctx, ctx.path(mapped.as_ref()), true)?;
    let inode = loc.inode()?;
    inode.ops.setattr(
        inode,
        &crate::vfs::inode::SetAttr {
            mode: Some(mode),
            ..Default::default()
        },
    )
}

/// Change owner and group of `path`.
pub fn chown(path: &str, uid: u32, gid: u32) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let loc = vfs.resolve(&ctx, ctx.path(mapped.as_ref()), true)?;
    let inode = loc.inode()?;
    inode.ops.setattr(
        inode,
        &crate::vfs::inode::SetAttr {
            uid: Some(uid),
            gid: Some(gid),
            ..Default::default()
        },
    )
}

/// Truncate the file at `path` to `size` bytes.
pub fn truncate(path: &str, size: u64) -> Result<()> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let loc = vfs.resolve(&ctx, ctx.path(mapped.as_ref()), true)?;
    let inode = loc.inode()?;
    inode.ops.truncate(inode, size)
}

/// Return filesystem usage statistics for the mount containing `path`.
pub fn statfs(path: &str) -> Result<StatFs> {
    let (vfs, ctx) = snapshot()?;
    let loc = vfs.resolve(&ctx, ctx.path(path), true)?;
    loc.mnt.fs.statfs()
}

/// Sync all mounted filesystems in the global VFS.
pub fn sync() {
    if let Ok((vfs, _)) = snapshot() {
        let _ = vfs.sync();
    }
}

/// Open `path` and return a file descriptor from the global compatibility table.
pub fn open(path: &str, flags: u32) -> Result<usize> {
    let mapped = map_path(path);
    let (vfs, ctx) = snapshot()?;
    let mode = if flags & O_CREAT != 0 {
        DEFAULT_FILE_MODE
    } else {
        0
    };
    let file = vfs.open(&ctx, ctx.path(mapped.as_ref()), flags, mode)?;
    let mut guard = GLOBAL.lock();
    let Some(state) = guard.as_mut() else {
        return Err(Errno::ENODEV);
    };
    let fd = state.fds.insert(file, false)?;
    Ok(fd)
}

/// Close a file descriptor in the global compatibility table.
pub fn close(fd: usize) -> Result<()> {
    let file = {
        let mut guard = GLOBAL.lock();
        let Some(state) = guard.as_mut() else {
            return Err(Errno::ENODEV);
        };
        state.fds.close(fd)?
    };
    drop(file);
    Ok(())
}

fn get_file(fd: usize) -> Result<Arc<File>> {
    let guard = GLOBAL.lock();
    let Some(state) = guard.as_ref() else {
        return Err(Errno::ENODEV);
    };
    state.fds.get(fd)
}

/// Read from an open file descriptor.
pub fn read(fd: usize, buf: &mut [u8]) -> Result<usize> {
    get_file(fd)?.read(buf)
}

/// Write to an open file descriptor.
pub fn write(fd: usize, buf: &[u8]) -> Result<usize> {
    get_file(fd)?.write(buf)
}

/// Seek an open file descriptor (`whence`: 0=SET, 1=CUR, 2=END).
pub fn seek(fd: usize, offset: i64, whence: u32) -> Result<u64> {
    let w = match whence {
        0 => Whence::Set,
        1 => Whence::Current,
        2 => Whence::End,
        _ => return Err(Errno::EINVAL),
    };
    get_file(fd)?.seek(offset, w)
}

/// Sync an open file descriptor.
pub fn fsync(fd: usize) -> Result<()> {
    get_file(fd)?.fsync()
}

/// Stat an open file descriptor.
pub fn fstat(fd: usize) -> Option<Stat> {
    get_file(fd).ok()?.stat().ok()
}
