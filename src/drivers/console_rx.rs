//! Bytes received on the console UART (ADR 0003 step K2). The interrupt
//! handler only moves them from the FIFO into a ring and wakes; the line
//! editor and the password prompt run in the thread that reads them.

/// Bytes the ring holds; a longer paste waits in the UART.
const CAPACITY: usize = 4096;
/// Ring entry that stands for bytes lost in the UART.
const LOST: u16 = 0x100;

/// The ring. After lost bytes, the rest of the damaged line is dropped.
pub struct Ring {
    items: [u16; CAPACITY],
    head: usize,
    len: usize,
    skipping: bool,
    overrun: bool,
}

impl Ring {
    /// An empty ring.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            items: [0; CAPACITY],
            head: 0,
            len: 0,
            skipping: false,
            overrun: false,
        }
    }

    /// True while one more byte, with its loss mark, fits.
    #[must_use]
    pub fn has_room(&self) -> bool {
        CAPACITY - self.len >= 2
    }

    /// True when nothing waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn put(&mut self, item: u16) {
        if self.len < CAPACITY {
            self.items[(self.head + self.len) % CAPACITY] = item;
            self.len += 1;
        }
    }

    /// Store a received byte; `lost` says bytes before it were overrun.
    pub fn push(&mut self, byte: u8, lost: bool) {
        if lost {
            self.put(LOST);
        }
        self.put(u16::from(byte));
    }

    /// The oldest byte of an undamaged line.
    pub fn pop(&mut self) -> Option<u8> {
        while self.len > 0 {
            let item = self.items[self.head];
            self.head = (self.head + 1) % CAPACITY;
            self.len -= 1;
            if item == LOST {
                (self.skipping, self.overrun) = (true, true);
                continue;
            }
            let byte = item as u8;
            if !self.skipping {
                return Some(byte);
            }
            self.skipping = byte != b'\r' && byte != b'\n';
        }
        None
    }

    /// Whether bytes were lost since the last call: what the reader holds of
    /// the current line is damaged.
    pub fn take_overrun(&mut self) -> bool {
        core::mem::take(&mut self.overrun)
    }
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
mod device {
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicBool, Ordering};

    use super::Ring;
    use crate::arch::gic::{Gic, SpiId};
    use crate::memory::devmap::{mmio, UART_RX_PHYS};
    use crate::sched::wait::WaitQueue;
    use crate::sync::spinlock::IrqSafeSpinlock;

    /// The console UART's interrupt.
    pub const UART_SPI: SpiId = SpiId(121);

    const BASE: u64 = mmio(UART_RX_PHYS);
    const FR: u64 = BASE + 0x18;
    const IMSC: u64 = BASE + 0x38;
    const ICR: u64 = BASE + 0x44;
    const FR_RXFE: u32 = 1 << 4;
    /// DR: the FIFO overran before this byte.
    const DR_OE: u32 = 1 << 11;
    /// Receive and receive-timeout interrupts.
    const RX_INTERRUPTS: u32 = (1 << 4) | (1 << 6);

    struct SyncRing {
        lock: IrqSafeSpinlock,
        ring: UnsafeCell<Ring>,
    }

    // SAFETY: `ring` is only accessed while `lock` (which masks IRQs) is held.
    unsafe impl Sync for SyncRing {}

    static RING: SyncRing = SyncRing {
        lock: IrqSafeSpinlock::new(),
        ring: UnsafeCell::new(Ring::new()),
    };

    fn with_ring<R>(work: impl FnOnce(&mut Ring) -> R) -> R {
        let _guard = RING.lock.lock();
        // SAFETY: `RING.lock` is held and masks IRQs, so no re-entry occurs.
        work(unsafe { &mut *RING.ring.get() })
    }
    static ARRIVED: WaitQueue = WaitQueue::new();
    /// The ring was full, so the receive interrupt is masked.
    static THROTTLED: AtomicBool = AtomicBool::new(false);

    fn read(register: u64) -> u32 {
        // SAFETY: a PL011 register in the device map.
        unsafe { core::ptr::read_volatile(register as *const u32) }
    }

    fn write(register: u64, value: u32) {
        // SAFETY: a PL011 register in the device map.
        unsafe { core::ptr::write_volatile(register as *mut u32, value) }
    }

    /// Move the FIFO into the ring while it has room.
    fn pull(ring: &mut Ring) {
        while ring.has_room() && read(FR) & FR_RXFE == 0 {
            let data = read(BASE);
            ring.push(data as u8, data & DR_OE != 0);
        }
    }

    /// Enable the receive interrupt.
    pub fn init() {
        write(ICR, 0x7FF);
        write(IMSC, RX_INTERRUPTS);
        // SAFETY: called once at boot, with the GIC up.
        unsafe {
            Gic::set_config(UART_SPI.intid(), 0b00);
            Gic::set_priority(UART_SPI.intid(), 0x60);
            Gic::set_target(UART_SPI.intid(), 0x01);
            Gic::enable_spi(UART_SPI);
        }
    }

    /// The interrupt handler's part: move bytes and wake.
    pub fn on_irq() {
        with_ring(|ring| {
            write(ICR, RX_INTERRUPTS);
            pull(ring);
            if !ring.has_room() {
                THROTTLED.store(true, Ordering::Relaxed);
                write(IMSC, 0);
            }
        });
        ARRIVED.wake_all();
    }

    /// The next byte, if one has arrived; also works with interrupts masked.
    pub fn read_byte() -> Option<u8> {
        with_ring(|ring| {
            if ring.is_empty() {
                pull(ring);
            }
            let byte = ring.pop();
            if ring.has_room() && THROTTLED.swap(false, Ordering::Relaxed) {
                write(IMSC, RX_INTERRUPTS);
            }
            byte
        })
    }

    /// See [`Ring::take_overrun`].
    pub fn take_overrun() -> bool {
        with_ring(Ring::take_overrun)
    }

    /// Sleep until a byte has arrived or `timeout` has passed.
    pub fn wait_for(timeout: core::time::Duration) {
        // Nothing kills the console thread.
        let _ = ARRIVED.wait_until_timeout(|| !with_ring(|r| r.is_empty()), timeout, false);
    }

    /// Sleep until a byte has arrived.
    pub fn wait() {
        ARRIVED.wait_until(|| !with_ring(|r| r.is_empty()));
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub use device::{init, on_irq, read_byte, take_overrun, wait, wait_for, UART_SPI};

/// Host tests read the fake console.
#[cfg(any(not(target_arch = "aarch64"), feature = "std"))]
pub fn read_byte() -> Option<u8> {
    crate::drivers::uart::Uart10::read_byte_nb()
}

/// The fake console loses nothing.
#[cfg(any(not(target_arch = "aarch64"), feature = "std"))]
pub fn take_overrun() -> bool {
    false
}

/// The fake console has no interrupt to wait for.
#[cfg(any(not(target_arch = "aarch64"), feature = "std"))]
pub fn wait() {
    core::hint::spin_loop();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(ring: &mut Ring) -> Vec<u8> {
        std::iter::from_fn(|| ring.pop()).collect()
    }

    #[test]
    fn bytes_come_out_in_order() {
        let mut ring = Ring::new();
        b"ab\n".iter().for_each(|&b| ring.push(b, false));
        assert_eq!(drain(&mut ring), b"ab\n");
        assert!(!ring.take_overrun());
    }

    #[test]
    fn a_line_with_lost_bytes_is_dropped_to_its_end() {
        let mut ring = Ring::new();
        b"ok\nrm ".iter().for_each(|&b| ring.push(b, false));
        ring.push(b'x', true);
        b"y\nnext\n".iter().for_each(|&b| ring.push(b, false));
        assert_eq!(drain(&mut ring), b"ok\nrm next\n");
        assert!(ring.take_overrun(), "the reader must drop what it holds");
        assert!(!ring.take_overrun());
    }

    #[test]
    fn a_full_ring_says_so_and_takes_no_more() {
        let mut ring = Ring::new();
        while ring.has_room() {
            ring.push(b'a', false);
        }
        assert_eq!(drain(&mut ring).len(), CAPACITY - 1);
        assert!(ring.has_room() && ring.is_empty());
    }
}
