//! Filesystem subsystem — block devices, FATFS, prefix map, legacy dev/proc/sys

pub mod block_dev;
#[cfg(feature = "qemu_raspi5b")]
pub mod boot_disk;
pub mod devfs;
pub mod fatfs;
pub mod prefix_map;
pub mod procfs;
pub mod sysfs;
