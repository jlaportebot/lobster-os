//! The caller's memory, as `read` and `write` see it. Touching it may fault,
//! and resolving a fault may need the very file being read (its own mapping),
//! so the file layer faults it in while holding no lock and then copies with
//! a routine that cannot fault and stops short instead.

use crate::vfs::types::Result;
use core::ops::Range;

/// Where a read puts its bytes.
pub trait UserSink {
    fn size(&self) -> usize;
    /// Make `range` ready for writing, as far as possible. Called with no
    /// lock held.
    ///
    /// # Errors
    /// `EFAULT` when not even the first byte of `range` can be written.
    fn fault_in(&mut self, range: Range<usize>) -> Result<()>;
    /// Copy `src` to offset `at` without faulting; returns how much fitted
    /// before the first byte that is not ready.
    fn copy_out(&mut self, at: usize, src: &[u8]) -> usize;
}

/// Where a write takes its bytes from.
pub trait UserSource {
    fn size(&self) -> usize;
    /// As [`UserSink::fault_in`], for reading.
    ///
    /// # Errors
    /// `EFAULT` when not even the first byte of `range` can be read.
    fn fault_in(&self, range: Range<usize>) -> Result<()>;
    /// Copy from offset `at` into `dst` without faulting; returns how much
    /// came before the first byte that is not ready.
    fn copy_in(&self, at: usize, dst: &mut [u8]) -> usize;
}

/// Kernel memory is always ready.
impl UserSink for [u8] {
    fn size(&self) -> usize {
        self.len()
    }
    fn fault_in(&mut self, _range: Range<usize>) -> Result<()> {
        Ok(())
    }
    fn copy_out(&mut self, at: usize, src: &[u8]) -> usize {
        self[at..at + src.len()].copy_from_slice(src);
        src.len()
    }
}

impl UserSource for [u8] {
    fn size(&self) -> usize {
        self.len()
    }
    fn fault_in(&self, _range: Range<usize>) -> Result<()> {
        Ok(())
    }
    fn copy_in(&self, at: usize, dst: &mut [u8]) -> usize {
        dst.copy_from_slice(&self[at..at + dst.len()]);
        dst.len()
    }
}
