//! Synchronization primitives for LobsterOS

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub mod mutex;
pub mod spinlock;
pub use spinlock::Spinlock;
