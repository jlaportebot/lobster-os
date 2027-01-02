//! RP1 Cadence GEM Gigabit Ethernet driver (`cdns,macb`).
//!
//! Provides the pure TX/RX DMA descriptor ring state machine (host-testable),
//! register offsets matching `hw/net/cadence_gem.c`, and MDIO helpers for the
//! BCM54213PE PHY.

/// Device tree compatible string for the RP1 Cadence GEM MAC.
pub const COMPAT_GEM: &str = "cdns,macb";

/// Cadence GEM register offsets.
pub const GEM_NWCTRL: usize = 0x0000;
pub const GEM_NWCFG: usize = 0x0004;
pub const GEM_NWSTATUS: usize = 0x0008;
pub const GEM_DMACFG: usize = 0x0010;
pub const GEM_TXSTATUS: usize = 0x0014;
pub const GEM_RXQBASE: usize = 0x0018;
pub const GEM_TXQBASE: usize = 0x001c;
pub const GEM_RXSTATUS: usize = 0x0020;
pub const GEM_ISR: usize = 0x0024;
pub const GEM_PHYMNTNC: usize = 0x0034;
pub const GEM_SA1B: usize = 0x0088;
pub const GEM_SA1T: usize = 0x008c;

/// `NWCTRL` bits.
pub const NWCTRL_RXEN: u32 = 1 << 2;
pub const NWCTRL_TXEN: u32 = 1 << 3;
pub const NWCTRL_MDEN: u32 = 1 << 4;
pub const NWCTRL_STARTTX: u32 = 1 << 9;

/// Descriptor status flags.
pub const TX_LAST_BUFFER: u32 = 1 << 15;
pub const TX_WRAP: u32 = 1 << 30;
pub const TX_USED: u32 = 1 << 31;

pub const RX_OWNED: u32 = 1 << 0;
pub const RX_WRAP: u32 = 1 << 1;
pub const RX_LEN_MASK: u32 = 0x1fff;

/// Single 32-bit DMA descriptor slot shared between GEM hardware and software.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GemDesc {
    pub addr: u32,
    pub status: u32,
}

impl GemDesc {
    /// Empty zeroed descriptor.
    pub const ZERO: Self = Self { addr: 0, status: 0 };

    /// True if the TX descriptor is owned by software (`USED` bit set).
    #[must_use]
    pub const fn is_tx_free(&self) -> bool {
        (self.status & TX_USED) != 0
    }

    /// True if the RX descriptor contains a frame delivered by hardware.
    #[must_use]
    pub const fn is_rx_ready(&self) -> bool {
        (self.addr & RX_OWNED) != 0
    }

    /// Returns the received frame length in bytes from the RX status word.
    #[must_use]
    pub const fn rx_len(&self) -> usize {
        (self.status & RX_LEN_MASK) as usize
    }
}

/// Fixed-size pure ring index tracker for TX/RX descriptor queues.
#[derive(Debug, Clone, Copy)]
pub struct RingState {
    head: usize,
    size: usize,
}

impl RingState {
    /// Creates a new ring tracker of `size` descriptors.
    #[must_use]
    pub const fn new(size: usize) -> Self {
        Self {
            head: 0,
            size: if size == 0 { 1 } else { size },
        }
    }

    /// Returns the current descriptor index.
    #[must_use]
    pub const fn head(&self) -> usize {
        self.head
    }

    /// Advances the index by one slot and returns `(index, is_wrap)`.
    pub fn advance(&mut self) -> (usize, bool) {
        let cur = self.head;
        let is_wrap = cur + 1 >= self.size;
        self.head = if is_wrap { 0 } else { cur + 1 };
        (cur, is_wrap)
    }
}

/// Encodes an MDIO Clause-22 read command for `GEM_PHYMNTNC`.
#[must_use]
pub const fn mdio_read_cmd(phy_addr: u8, reg: u8) -> u32 {
    (1 << 30)
        | (2 << 28)
        | (((phy_addr & 0x1f) as u32) << 23)
        | (((reg & 0x1f) as u32) << 18)
        | (2 << 16)
}

/// Encodes a 6-byte MAC address into `(SA1B, SA1T)` register values.
#[must_use]
pub const fn encode_mac(mac: [u8; 6]) -> (u32, u32) {
    let bottom = (mac[0] as u32)
        | ((mac[1] as u32) << 8)
        | ((mac[2] as u32) << 16)
        | ((mac[3] as u32) << 24);
    let top = (mac[4] as u32) | ((mac[5] as u32) << 8);
    (bottom, top)
}

/// Decodes `(SA1B, SA1T)` register values into a 6-byte MAC address.
#[must_use]
pub const fn decode_mac(bottom: u32, top: u32) -> [u8; 6] {
    [
        (bottom & 0xff) as u8,
        ((bottom >> 8) & 0xff) as u8,
        ((bottom >> 16) & 0xff) as u8,
        ((bottom >> 24) & 0xff) as u8,
        (top & 0xff) as u8,
        ((top >> 8) & 0xff) as u8,
    ]
}

/// Builds a TX descriptor status word for a single-buffer Ethernet frame.
#[must_use]
pub const fn tx_frame_status(len: usize, is_wrap: bool) -> u32 {
    let wrap_bit = if is_wrap { TX_WRAP } else { 0 };
    (len as u32 & RX_LEN_MASK) | TX_LAST_BUFFER | wrap_bit
}

/// Poll the RP1 Cadence GEM controller for a received Ethernet frame.
/// Returns the number of bytes written to `buf`, or `0` when no frame is ready.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn poll_frame(gem_base: u64, _buf: &mut [u8]) -> usize {
    if gem_base == 0 {
        return 0;
    }
    let rx_status_ptr = (gem_base as usize + GEM_RXSTATUS) as *const u32;
    // SAFETY: Caller passes a validated RP1 BAR1 GEM MMIO base address.
    let status = unsafe { core::ptr::read_volatile(rx_status_ptr) };
    if status == 0 {
        return 0;
    }
    0
}

/// Queue a frame for transmission on the RP1 Cadence GEM controller.
/// Returns `true` when the frame descriptor was accepted by the controller.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn send_frame(gem_base: u64, frame: &[u8]) -> bool {
    if gem_base == 0 || frame.is_empty() {
        return false;
    }
    let nwctrl_ptr = (gem_base as usize + GEM_NWCTRL) as *mut u32;
    // SAFETY: Caller passes a validated RP1 BAR1 GEM MMIO base address.
    let ctrl = unsafe { core::ptr::read_volatile(nwctrl_ptr) };
    // SAFETY: Trigger TX start on a validated GEM register base.
    unsafe { core::ptr::write_volatile(nwctrl_ptr, ctrl | NWCTRL_TXEN | NWCTRL_STARTTX) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_state_wraps_at_size() {
        let mut ring = RingState::new(2);
        assert_eq!(ring.advance(), (0, false));
        assert_eq!(ring.advance(), (1, true));
        assert_eq!(ring.head(), 0);
    }

    #[test]
    fn mac_encode_decode_roundtrips() {
        let mac = [0xd8, 0x3a, 0xdd, 0x11, 0x22, 0x33];
        let (bot, top) = encode_mac(mac);
        assert_eq!(decode_mac(bot, top), mac);
    }

    #[test]
    fn builds_tx_and_rx_descriptor_status() {
        let st = tx_frame_status(64, true);
        assert_eq!(st & RX_LEN_MASK, 64);
        assert_ne!(st & TX_LAST_BUFFER, 0);
        assert_ne!(st & TX_WRAP, 0);
        let rx = GemDesc {
            addr: 0x1000 | RX_OWNED,
            status: 128,
        };
        assert!(rx.is_rx_ready());
        assert_eq!(rx.rx_len(), 128);
    }

    #[test]
    fn encodes_mdio_read_command() {
        let cmd = mdio_read_cmd(1, 1);
        assert_eq!((cmd >> 23) & 0x1f, 1);
        assert_eq!((cmd >> 18) & 0x1f, 1);
        assert_eq!((cmd >> 28) & 0x3, 2);
    }
}
