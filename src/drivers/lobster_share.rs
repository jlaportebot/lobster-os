//! LobsterOS Shared Folder driver (guest side)
//!
//! Talks to the QEMU `lobster-share` MMIO device at 0x7d300000, which
//! exports a host directory (LBST_SHARE env var on the host). Protocol:
//!   - write a NUL-terminated relative path into NAMEBUF (0x100)
//!   - pick an op: 1=stat, 2=read, 3=list, 4=write, 5=create
//!   - OFFSET (0x10) / COUNT (0x14) drive chunked transfer through the
//!     4 KiB DATA window at 0x1000
//!   - STATUS (0x18): 1=done, 3=error, 4=eof; RESULT (0x20): bytes/size.
//!
//! Paths are jailed to the share root by the device (no `..`, no leading /).

use crate::memory::devmap::{mmio, LOBSTER_SHARE_PHYS};
const SHARE_BASE: u64 = mmio(LOBSTER_SHARE_PHYS);

const REG_MAGIC: u64 = 0x00; // "LSHR"
const REG_OP: u64 = 0x08;
const REG_OFFSET: u64 = 0x10;
const REG_COUNT: u64 = 0x14;
const REG_STATUS: u64 = 0x18;
const REG_RESULT: u64 = 0x20;
const REG_NAMEBUF: u64 = 0x100; // 256 bytes
const REG_DATA: u64 = 0x1000; // 4096 bytes

const MAGIC: u32 = 0x4C53_4852; // "LSHR"

const OP_STAT: u32 = 1;
const OP_READ: u32 = 2;
const OP_LIST: u32 = 3;
const OP_WRITE: u32 = 4;
const OP_CREATE: u32 = 5;

const STATUS_DONE: u32 = 1;
const STATUS_ERROR: u32 = 3;
const STATUS_EOF: u32 = 4;

const DATA_SIZE: usize = 4096;
const NAME_SIZE: usize = 256;

#[inline]
unsafe fn mmio_read32(offset: u64) -> u32 {
    core::ptr::read_volatile((SHARE_BASE + offset) as *const u32)
}

#[inline]
unsafe fn mmio_write32(offset: u64, val: u32) {
    core::ptr::write_volatile((SHARE_BASE + offset) as *mut u32, val)
}

#[inline]
unsafe fn mmio_read_bytes(offset: u64, buf: &mut [u8]) {
    crate::drivers::mmio::read_bytes(SHARE_BASE + offset, buf);
}

#[inline]
unsafe fn mmio_write_bytes(offset: u64, buf: &[u8]) {
    crate::drivers::mmio::write_bytes(SHARE_BASE + offset, buf);
}

/// Probe for the device. Some(()) if the share is present and configured.
pub fn detect() -> bool {
    unsafe { mmio_read32(REG_MAGIC) == MAGIC }
}

/// Is the share enabled (host set LBST_SHARE)? Disabled shares present the
/// magic but every op returns error — cheap probe: stat of "" errors.
pub fn enabled() -> bool {
    if !detect() {
        return false;
    }
    // Probe both paths; either failing is fine, but detect() already passed.
    stat("").is_none() || list_dir("", |_| {}).is_err()
}

/// Hand `path` to the device; false if it does not fit, because a shortened
/// path would name another file.
#[must_use]
fn set_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() >= NAME_SIZE {
        return false;
    }
    let mut namebuf = [0u8; NAME_SIZE];
    namebuf[..bytes.len()].copy_from_slice(bytes);
    // SAFETY: `namebuf` is exactly the device's name window.
    unsafe { mmio_write_bytes(REG_NAMEBUF, &namebuf) };
    true
}

/// File size in bytes, or None if missing.
pub fn stat(path: &str) -> Option<u64> {
    if !detect() {
        return None;
    }
    if !set_path(path) {
        return None;
    }
    unsafe {
        mmio_write32(REG_OP, OP_STAT);
        if mmio_read32(REG_STATUS) == STATUS_DONE {
            Some(mmio_read32(REG_RESULT) as u64)
        } else {
            None
        }
    }
}

/// Read a whole file into a Vec. Returns None on error.
pub fn read_file(path: &str) -> Option<alloc::vec::Vec<u8>> {
    let size = stat(path)?;
    let mut out = alloc::vec::Vec::with_capacity(size as usize);
    let mut offset: u64 = 0;
    let mut window = alloc::vec![0u8; DATA_SIZE];
    loop {
        if !set_path(path) {
            return None;
        }
        unsafe {
            mmio_write32(REG_OFFSET, offset as u32);
            mmio_write32(REG_COUNT, DATA_SIZE as u32);
            mmio_write32(REG_OP, OP_READ);
            let status = mmio_read32(REG_STATUS);
            if status == STATUS_ERROR {
                return None;
            }
            let got = mmio_read32(REG_RESULT) as usize;
            if got == 0 {
                break;
            }
            mmio_read_bytes(REG_DATA, &mut window);
            out.extend_from_slice(&window[..got.min(DATA_SIZE)]);
            offset += got as u64;
            if status == STATUS_EOF {
                break;
            }
        }
        if offset >= size && size > 0 {
            break;
        }
    }
    Some(out)
}

/// Write a whole file (creates it). Returns Ok(byte count) or Err.
pub fn write_file(path: &str, data: &[u8]) -> Result<usize, &'static str> {
    if !detect() {
        return Err("share device absent");
    }
    if !set_path(path) {
        return Err("path too long");
    }
    unsafe {
        mmio_write32(REG_OP, OP_CREATE);
        if mmio_read32(REG_STATUS) == STATUS_ERROR {
            return Err("create failed");
        }
    }
    let mut offset: usize = 0;
    while offset < data.len() {
        let chunk = (data.len() - offset).min(DATA_SIZE);
        if !set_path(path) {
            return Err("path too long");
        }
        unsafe {
            mmio_write_bytes(REG_DATA, &data[offset..offset + chunk]);
            mmio_write32(REG_OFFSET, offset as u32);
            mmio_write32(REG_COUNT, chunk as u32);
            mmio_write32(REG_OP, OP_WRITE);
            if mmio_read32(REG_STATUS) == STATUS_ERROR {
                return Err("write failed");
            }
        }
        offset += chunk;
    }
    Ok(data.len())
}

/// List a directory: calls f(name) for every entry. Directory iteration
/// starts by resetting OFFSET to 0.
pub fn list_dir<F: FnMut(&str)>(path: &str, mut f: F) -> Result<(), &'static str> {
    if !detect() {
        return Err("share device absent");
    }
    // Reset any prior iteration, then list.
    if !set_path(path) {
        return Err("path too long");
    }
    unsafe {
        mmio_write32(REG_OFFSET, 0);
    }
    loop {
        if !set_path(path) {
            return Err("path too long");
        }
        unsafe {
            mmio_write32(REG_OP, OP_LIST);
            let status = mmio_read32(REG_STATUS);
            if status == STATUS_ERROR {
                return Err("list failed");
            }
            if status == STATUS_EOF {
                return Ok(());
            }
            let count = mmio_read32(REG_RESULT);
            if count == 0 {
                return Ok(());
            }
            let mut namebuf = [0u8; NAME_SIZE];
            mmio_read_bytes(REG_NAMEBUF, &mut namebuf);
            let end = namebuf.iter().position(|&b| b == 0).unwrap_or(NAME_SIZE);
            let name = core::str::from_utf8(&namebuf[..end]).unwrap_or("");
            if !name.is_empty() {
                f(name);
            }
        }
    }
}

/// Why [`stat_checked`] has no size to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatError {
    /// Nothing exists at the path.
    NotFound,
    /// Something may exist there, but it cannot be inspected.
    Failed,
}

/// [`stat`] that tells a missing file from one it cannot inspect. The device
/// reports every failure alike, so absence is proven from folder listings.
///
/// # Errors
/// See [`StatError`].
pub fn stat_checked(path: &str) -> Result<u64, StatError> {
    match stat(path) {
        Some(size) => Ok(size),
        None if detect() && path.len() < NAME_SIZE && is_absent(path, &holds) => {
            Err(StatError::NotFound)
        }
        None => Err(StatError::Failed),
    }
}

/// Whether the folder `dir` lists `name`; `None` if it cannot be listed.
fn holds(dir: &str, name: &str) -> Option<bool> {
    let mut found = false;
    list_dir(dir, |entry| found |= entry == name).ok()?;
    Some(found)
}

/// Whether `path` is certainly absent, judged by the listings `holds` gives
/// of the folders above it.
fn is_absent(path: &str, holds: &impl Fn(&str, &str) -> Option<bool>) -> bool {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    match holds(dir, name) {
        Some(found) => !found,
        None => !dir.is_empty() && is_absent(dir, holds),
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    /// A share holding `dir/file` and `locked/`, which cannot be listed.
    fn holds(dir: &str, name: &str) -> Option<bool> {
        match dir {
            "" => Some(["dir", "locked", "file"].contains(&name)),
            "dir" => Some(name == "file"),
            _ => None,
        }
    }

    #[test]
    fn only_a_name_missing_from_a_listing_is_absent() {
        for path in ["new", "dir/new", "gone/new", "gone/deeper/new"] {
            assert!(is_absent(path, &holds), "{path}");
        }
        for path in ["file", "dir/file", "locked/x", "locked/a/x", "file/x"] {
            assert!(!is_absent(path, &holds), "{path}");
        }
        assert!(!is_absent("new", &|_, _| None), "nothing can be listed");
    }
}
