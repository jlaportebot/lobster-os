//! BCM2835 property mailbox channel driver

use crate::memory::devmap::{mmio, MAILBOX_PHYS};
use crate::memory::{virt_to_phys, VirtAddr};
const MAILBOX_BASE: u64 = mmio(MAILBOX_PHYS);

/// Mailbox registers
const MAILBOX_READ: u64 = MAILBOX_BASE;
const MAILBOX_STATUS: u64 = MAILBOX_BASE + 0x18;
const MAILBOX_WRITE: u64 = MAILBOX_BASE + 0x20;

/// Alignment of a property buffer: the low four bits carry the channel.
const PROPERTY_ALIGN: u64 = 16;

/// The 32-bit bus address the firmware uses for the buffer at kernel address
/// `va`, or `None` when the buffer is not one the firmware can reach.
#[must_use]
pub(crate) fn bus_address(va: u64) -> Option<u32> {
    let pa = virt_to_phys(VirtAddr::new(va))?.0;
    u32::try_from(pa).ok().filter(|_| pa % PROPERTY_ALIGN == 0)
}

/// A property message the firmware can be pointed at.
#[repr(C, align(16))]
pub struct PropertyMessage<const WORDS: usize>(pub [u32; WORDS]);

/// Mailbox channels
const MAILBOX_CHANNEL_PROPERTY: u32 = 8;

/// Mailbox status flags
const MAILBOX_STATUS_EMPTY: u32 = 0x40000000;
const MAILBOX_STATUS_FULL: u32 = 0x80000000;

/// Initialize the mailbox
pub fn init() {
    // Nothing to do for now
}

/// Send a message to the mailbox
pub fn send_message(channel: u32, data: u32) -> Result<u32, MailboxError> {
    // Wait for the mailbox to be ready (bounded — return Timeout if no mailbox)
    let mut spin = 0u32;
    const SPIN_LIMIT: u32 = 1_000_000;
    while unsafe { core::ptr::read_volatile(MAILBOX_STATUS as *const u32) } & MAILBOX_STATUS_FULL
        != 0
    {
        crate::arch::cpu::nop();
        spin += 1;
        if spin >= SPIN_LIMIT {
            return Err(MailboxError::Timeout);
        }
    }

    // Send the message
    let msg = (data & !0xF) | (channel & 0xF);
    unsafe { core::ptr::write_volatile(MAILBOX_WRITE as *mut u32, msg) };

    // Wait for a response (bounded — return Timeout if no mailbox replies)
    spin = 0;
    loop {
        // Wait for the mailbox to have data
        while unsafe { core::ptr::read_volatile(MAILBOX_STATUS as *const u32) }
            & MAILBOX_STATUS_EMPTY
            != 0
        {
            crate::arch::cpu::nop();
            spin += 1;
            if spin >= SPIN_LIMIT {
                return Err(MailboxError::Timeout);
            }
        }

        // Read the message
        let msg = unsafe { core::ptr::read_volatile(MAILBOX_READ as *const u32) };

        // Check if it's for our channel
        if (msg & 0xF) == channel {
            let data = msg & !0xF;
            return Ok(data);
        }
    }
}

/// Mailbox error types
#[derive(Debug)]
pub enum MailboxError {
    Timeout,
    InvalidChannel,
    InvalidData,
}

/// Send a property message to the mailbox
/// Returns true if successful, false otherwise
pub fn property_call(buf: &mut [u32]) -> bool {
    // Build the property message
    // buf[0] = size
    // buf[1] = code (0 = request)
    // buf[2..] = tags...
    // Last tag must be 0

    // Calculate size
    let mut size = 0u32;
    let mut i = 0;
    while i < buf.len() && buf[i] != 0 {
        size += 4;
        i += 1;
        if i >= buf.len() {
            break;
        }
        // Skip value buffer
        let val_size = buf[i] as usize;
        size += 4 + (val_size as u32);
        i += 1 + val_size;
    }
    // Add end tag
    size += 4;

    buf[0] = size;
    buf[1] = 0; // request

    // Send to property channel
    let buf_addr = buf.as_ptr() as usize;
    let buf_len = core::mem::size_of_val(buf);
    let Some(msg_ptr) = bus_address(buf_addr as u64) else {
        return false;
    };
    // SAFETY: `buf` is a live kernel slice, so its address range is mapped and cacheable.
    unsafe { crate::memory::cache::clean_dcache_range(buf_addr, buf_len) };
    let sent = send_message(MAILBOX_CHANNEL_PROPERTY, msg_ptr);
    // SAFETY: same range as above; the firmware has finished writing the reply.
    unsafe { crate::memory::cache::invalidate_dcache_range(buf_addr, buf_len) };
    match sent {
        Ok(response) => {
            // Check response code
            if response & 0xFFFF == 0 {
                return false;
            }
            // Copy response back to buffer
            // In a real implementation, we'd read the response
            true
        }
        Err(_) => false,
    }
}

/// Get the firmware revision
pub fn get_firmware_revision() -> Result<u32, MailboxError> {
    // This is a simplified implementation
    // In a real implementation, we would send a property message to get the firmware revision
    Ok(0)
}

/// Get the board model
pub fn get_board_model() -> Result<u32, MailboxError> {
    // This is a simplified implementation
    // In a real implementation, we would send a property message to get the board model
    Ok(0)
}

/// Get the board revision
pub fn get_board_revision() -> Result<u32, MailboxError> {
    // This is a simplified implementation
    // In a real implementation, we would send a property message to get the board revision
    Ok(0)
}

/// Get the ARM memory
pub fn get_arm_memory() -> Result<(u32, u32), MailboxError> {
    // This is a simplified implementation
    // In a real implementation, we would send a property message to get the ARM memory
    Ok((0, 0))
}
