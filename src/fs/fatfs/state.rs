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
/// Where that bit is in the first FAT block.
const CLEAN_BYTE: usize = 7;
const CLEAN_BIT: u8 = (CLEAN_SHUTDOWN >> 24) as u8;

impl FatVolume<'_> {
    /// True when any mark says the volume was not unmounted. Every FAT copy
    /// is looked at: a cut can leave only some of them written.
    pub(super) fn is_marked_dirty(&mut self) -> Result<bool, FatError> {
        let mut dirty = self.disk.read(0)?[OFF_STATE] & STATE_DIRTY != 0;
        for copy in 0..self.geo.fat_copies() {
            let sector = self
                .disk
                .read(self.geo.fat_start() + copy * self.geo.fat_blocks())?;
            // Bit 27 of entry 1, in the last of its four bytes.
            dirty |= sector[CLEAN_BYTE] & CLEAN_BIT == 0;
        }
        Ok(dirty)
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
        self.fat.set_reserved_entry(self.disk, &self.geo, entry)?;
        self.disk.barrier()
    }
}
