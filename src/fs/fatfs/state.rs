//! The standard "not cleanly unmounted" marks: bit 0 of the boot sector's
//! state byte (as Linux uses it) and the clean-shutdown bit of FAT entry 1.
//! Both are set and durable before the first change of a mount, and cleared
//! only by `unmount`.

use super::{FatError, FatVolume};

/// Offset of the FAT32 boot sector state byte.
const OFF_STATE: usize = 65;
/// State bit: the volume is in use or was not unmounted.
const STATE_DIRTY: u8 = 0x01;
/// FAT entry 1: set when the volume was shut down cleanly.
const CLEAN_SHUTDOWN: u32 = 0x0800_0000;

impl FatVolume<'_> {
    /// True when either mark says the volume was not unmounted.
    pub(super) fn is_marked_dirty(&mut self) -> Result<bool, FatError> {
        let boot = self.disk.read(0)?;
        let entry = self.fat.reserved_entry(self.disk, &self.geo)?;
        Ok(boot[OFF_STATE] & STATE_DIRTY != 0 || entry & CLEAN_SHUTDOWN == 0)
    }

    /// Write both marks and make them durable.
    pub(super) fn set_marks(&mut self, dirty: bool) -> Result<(), FatError> {
        let mut boot = self.disk.read(0)?;
        boot[OFF_STATE] &= !STATE_DIRTY;
        boot[OFF_STATE] |= u8::from(dirty) * STATE_DIRTY;
        self.disk.write(0, &boot)?;
        let mut entry = self.fat.reserved_entry(self.disk, &self.geo)? | CLEAN_SHUTDOWN;
        if dirty {
            entry &= !CLEAN_SHUTDOWN;
        }
        self.fat
            .set_reserved_entry(self.disk, &self.geo, entry)?;
        self.disk.barrier()
    }
}
