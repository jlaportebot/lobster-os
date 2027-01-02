//! Raspberry Pi 5 firmware mailbox RTC driver (`rpi-rtc`).
//!
//! Uses mailbox property tags `0x00030087` (`GET_RTC_REG`) and
//! `0x00038087` (`SET_RTC_REG`) matching `hw/misc/bcm2835_property.c`.

/// Mailbox property tag: read an RTC register.
pub const TAG_GET_RTC_REG: u32 = 0x0003_0087;
/// Mailbox property tag: write an RTC register.
pub const TAG_SET_RTC_REG: u32 = 0x0003_8087;
/// RTC register ID holding wall-clock Unix seconds.
pub const RTC_REG_TIME: u32 = 0x00;

/// Property buffer length in 32-bit words (32 bytes, 16-byte aligned).
pub const RTC_MSG_WORDS: usize = 8;

/// Encodes a `GET_RTC_REG` property message packet.
#[must_use]
pub const fn encode_get_rtc_msg(reg_id: u32) -> [u32; RTC_MSG_WORDS] {
    [
        (RTC_MSG_WORDS * 4) as u32,
        0,
        TAG_GET_RTC_REG,
        8,
        4,
        reg_id,
        0,
        0,
    ]
}

/// Encodes a `SET_RTC_REG` property message packet.
#[must_use]
pub const fn encode_set_rtc_msg(reg_id: u32, value: u32) -> [u32; RTC_MSG_WORDS] {
    [
        (RTC_MSG_WORDS * 4) as u32,
        0,
        TAG_SET_RTC_REG,
        8,
        8,
        reg_id,
        value,
        0,
    ]
}

/// Extracts the RTC register value from a completed `GET_RTC_REG` response.
#[must_use]
pub const fn decode_rtc_value(msg: &[u32; RTC_MSG_WORDS]) -> u32 {
    msg[6]
}

/// Read the current Unix timestamp (seconds) from the firmware mailbox RTC.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn read_unix_seconds() -> Option<u32> {
    let mut msg = crate::drivers::mailbox::PropertyMessage(encode_get_rtc_msg(RTC_REG_TIME));
    if crate::drivers::mailbox::property_call(&mut msg.0) {
        Some(decode_rtc_value(&msg.0))
    } else {
        None
    }
}

/// Write a Unix timestamp (seconds) to the firmware mailbox RTC.
#[cfg(target_arch = "aarch64")]
pub fn write_unix_seconds(secs: u32) -> bool {
    let mut msg = crate::drivers::mailbox::PropertyMessage(encode_set_rtc_msg(RTC_REG_TIME, secs));
    crate::drivers::mailbox::property_call(&mut msg.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_get_and_set_rtc_packets() {
        let get_msg = encode_get_rtc_msg(RTC_REG_TIME);
        assert_eq!(get_msg[0], 32);
        assert_eq!(get_msg[2], TAG_GET_RTC_REG);
        assert_eq!(get_msg[5], RTC_REG_TIME);

        let set_msg = encode_set_rtc_msg(RTC_REG_TIME, 1_700_000_000);
        assert_eq!(set_msg[2], TAG_SET_RTC_REG);
        assert_eq!(set_msg[6], 1_700_000_000);
        assert_eq!(decode_rtc_value(&set_msg), 1_700_000_000);
    }
}
