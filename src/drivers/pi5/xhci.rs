//! RP1 dual DWC3 xHCI USB host controller driver (`BAR1 + 0x200000` / `0x300000`).
//!
//! Provides pure TRB encoding/decoding, command/event ring state machines with
//! cycle-bit wrap handling, `PORTSC` decoding, and MMIO initialization respecting
//! 64-bit lo-before-hi register write ordering.

/// xHCI capability register offsets.
pub const XHCI_CAPLENGTH: usize = 0x00;
pub const XHCI_HCSPARAMS1: usize = 0x04;
pub const XHCI_DBOFF: usize = 0x14;
pub const XHCI_RTSOFF: usize = 0x18;

/// xHCI operational register offsets (relative to `cap_base + caplength`).
pub const OP_USBCMD: usize = 0x00;
pub const OP_USBSTS: usize = 0x04;
pub const OP_CONFIG: usize = 0x38;
pub const OP_DCBAAP: usize = 0x30;
pub const OP_CRCR: usize = 0x18;
pub const OP_PORTSC_BASE: usize = 0x400;
pub const OP_PORT_STRIDE: usize = 0x10;

/// xHCI interrupter 0 register offsets (relative to `rtsoff + 0x20`).
pub const IR_ERSTSZ: usize = 0x08;
pub const IR_ERSTBA: usize = 0x10;
pub const IR_ERDP: usize = 0x18;

/// `USBCMD` bits.
pub const USBCMD_RUN: u32 = 1 << 0;
pub const USBCMD_HCRST: u32 = 1 << 1;
pub const USBCMD_INTE: u32 = 1 << 2;

/// `USBSTS` bits.
pub const USBSTS_HCH: u32 = 1 << 0;

/// `PORTSC` bits and speed codes.
pub const PORTSC_CCS: u32 = 1 << 0;
pub const PORTSC_PED: u32 = 1 << 1;
pub const PORTSC_PR: u32 = 1 << 4;
pub const PORTSC_SPEED_SHIFT: u32 = 10;
pub const PORTSC_SPEED_MASK: u32 = 0x0f;

/// xHCI TRB type codes.
pub const TRB_TYPE_NORMAL: u32 = 1;
pub const TRB_TYPE_LINK: u32 = 6;
pub const TRB_TYPE_ENABLE_SLOT: u32 = 9;
pub const TRB_TYPE_ADDRESS_DEVICE: u32 = 11;
pub const TRB_TYPE_CONFIGURE_EP: u32 = 12;
pub const TRB_TYPE_TRANSFER_EVENT: u32 = 32;
pub const TRB_TYPE_CMD_COMPLETE: u32 = 33;

/// Control word bit masks for TRBs.
pub const TRB_CYCLE: u32 = 1 << 0;
pub const TRB_LINK_TC: u32 = 1 << 1;
pub const TRB_IOC: u32 = 1 << 5;
pub const TRB_TYPE_SHIFT: u32 = 10;
pub const TRB_TYPE_MASK: u32 = 0x3f;
pub const TRB_SLOT_SHIFT: u32 = 24;

/// Number of entries in the pure software TRB ring model.
pub const RING_LEN: usize = 16;

/// Decoded USB port status from `PORTSC`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortStatus {
    pub connected: bool,
    pub enabled: bool,
    pub speed: u8,
}

/// Decodes a `PORTSC` register word into [`PortStatus`].
#[must_use]
pub const fn decode_portsc(portsc: u32) -> PortStatus {
    PortStatus {
        connected: (portsc & PORTSC_CCS) != 0,
        enabled: (portsc & PORTSC_PED) != 0,
        speed: ((portsc >> PORTSC_SPEED_SHIFT) & PORTSC_SPEED_MASK) as u8,
    }
}

/// Single 16-byte xHCI Transfer Request Block (TRB).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trb {
    pub param: u64,
    pub status: u32,
    pub control: u32,
}

impl Trb {
    /// Zeroed TRB slot.
    pub const ZERO: Self = Self {
        param: 0,
        status: 0,
        control: 0,
    };

    /// Extracts the 6-bit TRB type field from `control`.
    #[must_use]
    pub const fn trb_type(&self) -> u32 {
        (self.control >> TRB_TYPE_SHIFT) & TRB_TYPE_MASK
    }

    /// Extracts the cycle bit from `control`.
    #[must_use]
    pub const fn cycle(&self) -> bool {
        (self.control & TRB_CYCLE) != 0
    }

    /// Extracts the slot ID encoded in bits 31:24 of `control`.
    #[must_use]
    pub const fn slot_id(&self) -> u8 {
        (self.control >> TRB_SLOT_SHIFT) as u8
    }

    /// Builds an Enable Slot command TRB.
    #[must_use]
    pub const fn enable_slot(cycle: bool) -> Self {
        Self {
            param: 0,
            status: 0,
            control: (TRB_TYPE_ENABLE_SLOT << TRB_TYPE_SHIFT) | (cycle as u32),
        }
    }

    /// Builds an Address Device command TRB.
    #[must_use]
    pub const fn address_device(input_ctx_phys: u64, slot_id: u8, cycle: bool) -> Self {
        Self {
            param: input_ctx_phys,
            status: 0,
            control: (TRB_TYPE_ADDRESS_DEVICE << TRB_TYPE_SHIFT)
                | ((slot_id as u32) << TRB_SLOT_SHIFT)
                | (cycle as u32),
        }
    }

    /// Builds a Configure Endpoint command TRB.
    #[must_use]
    pub const fn configure_endpoint(input_ctx_phys: u64, slot_id: u8, cycle: bool) -> Self {
        Self {
            param: input_ctx_phys,
            status: 0,
            control: (TRB_TYPE_CONFIGURE_EP << TRB_TYPE_SHIFT)
                | ((slot_id as u32) << TRB_SLOT_SHIFT)
                | (cycle as u32),
        }
    }

    /// Builds a Normal transfer TRB.
    #[must_use]
    pub const fn normal(buf_phys: u64, len: u32, ioc: bool, cycle: bool) -> Self {
        let ioc_bit = if ioc { TRB_IOC } else { 0 };
        Self {
            param: buf_phys,
            status: len,
            control: (TRB_TYPE_NORMAL << TRB_TYPE_SHIFT) | ioc_bit | (cycle as u32),
        }
    }

    /// Builds a Link TRB pointing back to `target_phys` with Toggle Cycle set.
    #[must_use]
    pub const fn link(target_phys: u64, cycle: bool) -> Self {
        Self {
            param: target_phys,
            status: 0,
            control: (TRB_TYPE_LINK << TRB_TYPE_SHIFT) | TRB_LINK_TC | (cycle as u32),
        }
    }
}

/// Fixed-size TRB ring tracker supporting producer enqueue and consumer dequeue.
pub struct TrbRing {
    pub trbs: [Trb; RING_LEN],
    pub index: usize,
    pub cycle: bool,
}

impl Default for TrbRing {
    fn default() -> Self {
        Self::new()
    }
}

impl TrbRing {
    /// Creates an empty ring with Producer/Consumer Cycle State = 1.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            trbs: [Trb::ZERO; RING_LEN],
            index: 0,
            cycle: true,
        }
    }

    /// Enqueues a command/transfer TRB, wrapping with a Link TRB on the last slot.
    pub fn enqueue(&mut self, mut trb: Trb, base_phys: u64) -> usize {
        let idx = self.index;
        let bit = self.cycle as u32;
        trb.control = (trb.control & !TRB_CYCLE) | bit;
        self.trbs[idx] = trb;
        self.index += 1;
        if self.index >= RING_LEN - 1 {
            self.trbs[RING_LEN - 1] = Trb::link(base_phys, self.cycle);
            self.index = 0;
            self.cycle = !self.cycle;
        }
        idx
    }

    /// Dequeues the next event TRB if its cycle bit matches `self.cycle`.
    pub fn dequeue_event(&mut self) -> Option<Trb> {
        let trb = self.trbs[self.index];
        if trb.cycle() != self.cycle {
            return None;
        }
        self.index += 1;
        if self.index >= RING_LEN {
            self.index = 0;
            self.cycle = !self.cycle;
        }
        Some(trb)
    }
}

/// Writes a 64-bit xHCI register using two 32-bit writes (low before high).
///
/// # Safety
/// `addr` must be a valid, mapped, 4-byte-aligned xHCI MMIO register address.
#[cfg(target_arch = "aarch64")]
pub unsafe fn write_reg64_lohi(addr: usize, value: u64) {
    let lo = (value & 0xffff_ffff) as u32;
    let hi = (value >> 32) as u32;
    // SAFETY: Caller guarantees valid mapped MMIO; low word precedes high word.
    unsafe {
        core::ptr::write_volatile(addr as *mut u32, lo);
        core::ptr::write_volatile((addr + 4) as *mut u32, hi);
    }
}

/// Reads capability register offsets and starts an RP1 xHCI controller.
///
/// # Safety
/// `base` must be a valid RP1 xHCI MMIO base; DMA addresses must be valid RAM.
#[cfg(target_arch = "aarch64")]
pub unsafe fn init_controller(base: u64, dcbaa_phys: u64, crcr_phys: u64, erstba_phys: u64) {
    let cap_base = base as usize;
    // SAFETY: Reading capability header from validated RP1 BAR1 xHCI window.
    let caplen = unsafe { core::ptr::read_volatile((cap_base + XHCI_CAPLENGTH) as *const u8) };
    // SAFETY: Reading HCSPARAMS1 to determine max device slots.
    let hcs1 = unsafe { core::ptr::read_volatile((cap_base + XHCI_HCSPARAMS1) as *const u32) };
    // SAFETY: Reading runtime register space offset.
    let rtsoff =
        unsafe { core::ptr::read_volatile((cap_base + XHCI_RTSOFF) as *const u32) } & !0x1f;
    let op_base = cap_base + usize::from(caplen);
    let ir0 = cap_base + rtsoff as usize + 0x20;
    let max_slots = (hcs1 & 0xff).max(1);
    // SAFETY: Reset controller and program DCBAAP, CRCR, ERST, then RUN.
    unsafe {
        core::ptr::write_volatile((op_base + OP_USBCMD) as *mut u32, USBCMD_HCRST);
        core::ptr::write_volatile((op_base + OP_CONFIG) as *mut u32, max_slots);
        write_reg64_lohi(op_base + OP_DCBAAP, dcbaa_phys);
        write_reg64_lohi(op_base + OP_CRCR, crcr_phys | 1);
        core::ptr::write_volatile((ir0 + IR_ERSTSZ) as *mut u32, 1);
        write_reg64_lohi(ir0 + IR_ERSTBA, erstba_phys);
        write_reg64_lohi(ir0 + IR_ERDP, erstba_phys);
        core::ptr::write_volatile((op_base + OP_USBCMD) as *mut u32, USBCMD_RUN | USBCMD_INTE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_trb_types() {
        let en = Trb::enable_slot(true);
        assert_eq!(en.trb_type(), TRB_TYPE_ENABLE_SLOT);
        assert!(en.cycle());

        let addr = Trb::address_device(0x1000, 3, true);
        assert_eq!(addr.trb_type(), TRB_TYPE_ADDRESS_DEVICE);
        assert_eq!(addr.slot_id(), 3);
        assert_eq!(addr.param, 0x1000);

        let cfg = Trb::configure_endpoint(0x2000, 4, false);
        assert_eq!(cfg.trb_type(), TRB_TYPE_CONFIGURE_EP);
        assert_eq!(cfg.slot_id(), 4);
        assert!(!cfg.cycle());

        let norm = Trb::normal(0x3000, 512, true, true);
        assert_eq!(norm.trb_type(), TRB_TYPE_NORMAL);
        assert_eq!(norm.status, 512);
        assert_ne!(norm.control & TRB_IOC, 0);
    }

    #[test]
    fn command_ring_wraps_and_toggles_cycle() {
        let mut ring = TrbRing::new();
        for _ in 0..(RING_LEN - 1) {
            ring.enqueue(Trb::enable_slot(true), 0x4000);
        }
        assert_eq!(ring.index, 0);
        assert!(!ring.cycle);
        let link = ring.trbs[RING_LEN - 1];
        assert_eq!(link.trb_type(), TRB_TYPE_LINK);
        assert_eq!(link.param, 0x4000);
        assert_ne!(link.control & TRB_LINK_TC, 0);
    }

    #[test]
    fn decodes_portsc_and_event_ring_dequeue() {
        let ps = decode_portsc(PORTSC_CCS | PORTSC_PED | (3 << PORTSC_SPEED_SHIFT));
        assert!(ps.connected);
        assert!(ps.enabled);
        assert_eq!(ps.speed, 3);

        let mut ev = TrbRing::new();
        assert_eq!(ev.dequeue_event(), None);
        ev.trbs[0] = Trb {
            param: 0x5000,
            status: 1 << 24,
            control: (TRB_TYPE_CMD_COMPLETE << TRB_TYPE_SHIFT) | TRB_CYCLE,
        };
        let got = ev.dequeue_event();
        assert!(got.is_some());
        assert_eq!(got.map(|t| t.trb_type()), Some(TRB_TYPE_CMD_COMPLETE));
        assert_eq!(ev.dequeue_event(), None);
    }
}
